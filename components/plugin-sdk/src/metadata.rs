// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Serializable discovery contracts. These are wire data, not ABI structs.

pub(crate) mod info;
pub(crate) mod port_formats;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context as _;
use drasi_contracts::{
    BootstrapAcceptance, ComponentDescriptor, ComponentId, ComponentRole, ComponentUpdateMode,
    ImplementationIdentity, OutputProgress, PluginIdentity, PortDescriptor, PortDirection,
    PortFormatAlternative, PortId, PortKind, PortPrimaries, ReactionCompletion, SchemaDescriptor,
    BOOTSTRAP_INPUT_PORT, BOOTSTRAP_OUTPUT_PORT,
};
use serde::{Deserialize, Serialize};

use crate::{abi, config::PublishedSchema};

/// The target triple this SDK was built for, published in plugin metadata.
pub const TARGET: &str = env!("DRASI_PLUGIN_TARGET");

/// The capabilities a factory declares for its components.
///
/// Only implemented capabilities have fields. Unknown fields are rejected, not
/// ignored. Optional query read semantics use the output-read extension; they
/// do not introduce a query execution role or expose host runtime objects.
///
/// `snapshot_inputs` lists the reaction input ports whose registered handler can
/// replace subscriber state from a snapshot. It must match the constructed reaction's
/// actual per-port handlers exactly; an empty list means no input supports it.
/// Each such port gets a bootstrap input ([`FactoryMetadata::bootstrap_ports`]),
/// so the graph connects it to its producers' current contents like a
/// continuous model's bootstrap: at each start the Host hands the handler each
/// producer's current contents, then the changes after them.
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
/// continuous model, which have inputs. The former supplies construction-time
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
    /// The component handles control messages ([`crate::PluginControlHandler`]).
    pub control: bool,
    /// The component reports its readiness through control messages; requires
    /// `control`.
    pub readiness: bool,
    /// The component is a linear transaction participant
    /// ([`crate::TransactionalComponent`]).
    pub transactional: bool,
    /// The continuous model may return part of its outputs and continue later.
    pub continuations: bool,
    /// Poll the continuous model's continuation once after successful startup,
    /// before admitting input, so it can replay recovered output.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub startup_continuation: bool,
    /// The component asks to be woken for work outside its inputs.
    pub wakeups: bool,
    /// The reaction inputs whose handler can replace subscriber state from a
    /// snapshot.
    pub snapshot_inputs: Vec<PortId>,
    /// The outputs with a registered snapshot provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_snapshots: Vec<PortId>,
    /// Configurable one-input views (output -> input). A constructed instance
    /// may project, serve a declared materialized snapshot instead, or offer
    /// neither for an event-only configuration. Inspection names the selection.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub output_projections: BTreeMap<PortId, PortId>,
    /// The outputs with a registered replay provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_replays: Vec<PortId>,
    /// The outputs with a registered snapshot-follow provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_follows: Vec<PortId>,
    /// Optional query read semantics over declared outputs, not an execution role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_queries: Vec<PortId>,
    /// The namespace the records of each declared output carry: the
    /// component's own ID, the port's output dataset
    /// (`dataset_namespace`), or the namespace each record arrives with. A
    /// definition can name an output's record namespace only when its port
    /// declares one that is not taken from the input.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub record_namespaces: BTreeMap<PortId, drasi_contracts::definition::RecordNamespace>,
    /// Include canonical output-state observations in query transform replies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub query_observations: bool,
    /// Retained recovery reads after positively completed query cleanup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub query_recovery_views: bool,
    /// The non-default schemas each port implements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_formats: Vec<PortFormatAlternative>,
    /// The designated primary input and output, if any.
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
    /// The component owns state outside the Host (for example rows or
    /// objects in an external system) that its Dispose permanently erases
    /// with `StateIntent::Erase`. Never implies permission to erase
    /// borrowed/shared state. The Host requests `Erase` on every deletion,
    /// and on the replacement of a reset (a state change of a kind that
    /// cannot rebuild its state), whether or not this is declared; a
    /// component that owns nothing completes it as a no-op.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub erases_owned_state: bool,
    /// The factory lists and erases the owned state of components that no
    /// longer exist, reached with a live component's settings
    /// ([`crate::OwnedStateInventory`], [`crate::Factory::owned_state_inventory`]),
    /// for orphan pruning. Requires `erases_owned_state`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owned_state_inventory: bool,
    /// The component exports instance management (`PluginComponent::management`)
    /// for live assessment and Pause/Stop boundary updates. Required exactly
    /// when `update_modes` names a boundary.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub management: bool,
    /// The retained-object boundaries the live component can apply a change
    /// at: InPlace (Pause) and Restart (Stop). The Host plans every change
    /// from the fingerprints and may build the component again (Recreate)
    /// whatever this lists; the live component's assessment may only lower
    /// that boundary to one listed here. These declarations are not
    /// storage/data proofs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub update_modes: Vec<ComponentUpdateMode>,
    /// The continuous model requires the host-owned indexed processing service.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexed_processing: bool,
    /// Transaction-owned requests and committed deadline observations through
    /// ScheduledProcessing. Requires atomic persistent processing resources.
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
    /// The non-indexed continuous model reports whether its configuration
    /// requests a provider; models without one start without allocating
    /// bootstrap state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bootstrap_optional: bool,
    /// Optional provider-driven initialization with atomic completion and the
    /// actual processing owner's durable state/progress services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_bootstrap: Option<PortId>,
    /// Whether the kind's components are Continuous Queries. Only a
    /// continuous model declares it; it never selects a different scheduler,
    /// storage path or evaluator owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continuous_query: bool,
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
/// graph; `delivery_reaction` and indexed processing
/// (`Capabilities::indexed_processing`) are required whenever declared.
/// Factory-level implementations (`activation_credentials` and
/// `bootstrap_coordination`) must be present exactly when declared;
/// `PluginDefinition::new` checks that.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostServices {
    /// A source resumes from the committed progress of one downstream owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_progress: bool,
    /// A single-output source admits events through a Host-owned channel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_admission: bool,
    /// A reaction or continuous model reads committed snapshots of graph outputs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_snapshot_reads: bool,
    /// A handled reaction whose deliveries the Host owns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_reaction: Option<crate::DeliveryReactionMode>,
    /// A batched reaction whose input batches the Host collects.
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
    /// Returns whether no Host service is declared.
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
                || matches!(
                    role,
                    ComponentRole::Reaction | ComponentRole::ContinuousModel
                ),
            "output snapshot reads require a reaction or continuous model"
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
            "a delivery reaction's deliveries are Host-owned; it cannot also declare Host-owned batching"
        );
        anyhow::ensure!(
            !self.bootstrap_coordination || (role == ComponentRole::Source && self.source_progress),
            "bootstrap coordination requires a source declaring source progress"
        );
        anyhow::ensure!(
            !(self.bootstrap_coordination && self.component_state),
            "bootstrap coordination cannot also declare component state"
        );
        Ok(())
    }
}

impl Capabilities {
    /// Returns the data input that receives provider bootstrap records, if any.
    pub fn provider_bootstrap(&self) -> Option<&PortId> {
        self.bootstrap_input().map(|(_, port)| port)
    }

    /// Returns the declared bootstrap handler profile and its data input.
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

    /// Returns whether any output read (snapshot, projection, replay or query)
    /// is declared.
    pub fn declares_output_reads(&self) -> bool {
        !self.output_snapshots.is_empty()
            || !self.output_projections.is_empty()
            || !self.output_replays.is_empty()
            || !self.output_queries.is_empty()
    }

    /// Returns whether any snapshot-follow output is declared.
    pub fn declares_output_follows(&self) -> bool {
        !self.output_follows.is_empty()
    }
}

pub use drasi_contracts::ResourceRole;

/// Returns the protocol version this SDK implements for the providers of a
/// resource role.
pub fn provider_protocol_version(role: ResourceRole) -> u32 {
    match role {
        ResourceRole::SecretStore => abi::secret_store::PROTOCOL_VERSION,
        ResourceRole::IdentityProvider => abi::identity::PROTOCOL_VERSION,
        ResourceRole::StateStore => 1,
    }
}

/// Returns the providers-extension category code of a resource role; state
/// stores have none, because they are linked statically.
pub fn provider_abi_category(role: ResourceRole) -> Option<u32> {
    match role {
        ResourceRole::SecretStore => Some(abi::providers::category::SECRET_STORE),
        ResourceRole::IdentityProvider => Some(abi::providers::category::IDENTITY),
        ResourceRole::StateStore => None,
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
    /// Provider kind (`<publisher>.<role>/<name>`) and implementation version.
    /// The plugin's provenance is filled in by the plugin definition.
    pub implementation: ImplementationIdentity,
    /// The resource role its providers have.
    pub role: ResourceRole,
    /// The role's protocol the factory implements.
    pub protocol_version: u32,
    /// The version of the configuration schema.
    pub configuration_version: u32,
    /// The published configuration schema.
    pub configuration: PublishedSchema,
    /// Every configuration field is described.
    pub details: crate::config::PublishedDetails,
    /// Concurrent requests per provider, 1..=64, for a secret store or an
    /// identity provider ([`Self::with_max_concurrency`]). A state store is
    /// called in process by its owners and declares none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u32>,
    /// The kind's four lists: what every provider of this kind provides and
    /// requires, and what one may provide or require depending on its
    /// configuration (for example `persistence` for a store that is not
    /// temporary). Claims are at the provider itself.
    #[serde(
        default,
        skip_serializing_if = "drasi_contracts::KindCapabilities::is_empty"
    )]
    pub kind_capabilities: drasi_contracts::KindCapabilities,
    /// The version of the kind's fingerprints ([`Self::fingerprints`]).
    /// Raise it only when the meaning of the fingerprints changes: a changed
    /// version is a state change of every provider of the kind.
    #[serde(default = "default_fingerprint_version")]
    pub fingerprint_version: u32,
}

impl ProviderFactoryMetadata {
    /// Returns a declaration with the role's protocol and kind lists, the
    /// default request concurrency (16; none for a state store) and the
    /// schema and details of `configuration`.
    pub fn new(
        implementation: ImplementationIdentity,
        role: ResourceRole,
        configuration_version: u32,
        configuration: &crate::config::Schema,
    ) -> Self {
        Self {
            implementation,
            role,
            protocol_version: provider_protocol_version(role),
            configuration_version,
            configuration: configuration.published(),
            details: configuration.details(),
            max_concurrency: (role != ResourceRole::StateStore).then(default_provider_concurrency),
            kind_capabilities: Self::role_provides(role),
            fingerprint_version: default_fingerprint_version(),
        }
    }

    /// Replaces the kind's four lists. Its `provides` must stay exactly the
    /// role's ([`drasi_contracts::KindCapabilities::secret_store`],
    /// [`identity_provider`](drasi_contracts::KindCapabilities::identity_provider),
    /// [`state_store`](drasi_contracts::KindCapabilities::state_store)), which
    /// [`Self::new`] already declares.
    pub fn with_kind_capabilities(
        mut self,
        capabilities: drasi_contracts::KindCapabilities,
    ) -> Self {
        self.kind_capabilities = capabilities;
        self
    }

    /// Sets the version of the kind's fingerprints.
    pub fn with_fingerprint_version(mut self, version: u32) -> Self {
        self.fingerprint_version = version;
        self
    }

    /// Sets how many requests one provider serves at once, 1..=64. Only a
    /// secret store or an identity provider declares it; [`Self::validate`]
    /// refuses it for a state store.
    pub fn with_max_concurrency(mut self, requests: u32) -> Self {
        self.max_concurrency = Some(requests);
        self
    }

    /// The requests one provider serves at once. Validated metadata of a
    /// secret store or an identity provider always declares it; a state
    /// store, which declares none, serves one caller at a time through this
    /// limit.
    pub fn max_concurrency(&self) -> u32 {
        self.max_concurrency.unwrap_or(1)
    }

    /// What every provider of a kind of `role` provides: `secrets` for a
    /// secret store, `identity` for an identity provider, and the two storage
    /// services for a state store.
    fn role_provides(role: ResourceRole) -> drasi_contracts::KindCapabilities {
        match role {
            ResourceRole::SecretStore => drasi_contracts::KindCapabilities::secret_store(),
            ResourceRole::IdentityProvider => {
                drasi_contracts::KindCapabilities::identity_provider()
            }
            ResourceRole::StateStore => drasi_contracts::KindCapabilities::state_store(),
        }
    }

    /// The fingerprints of a provider's `configuration`, computed from the
    /// published schema's change marks ([`crate::config::fingerprints`]):
    /// a changed state fingerprint means the data the provider keeps no
    /// longer applies, a changed runtime fingerprint that the provider is
    /// built again. The values at the JSON pointers in `unresolved`, and at
    /// secret fields, never enter them.
    pub fn fingerprints(
        &self,
        configuration: &serde_json::Value,
        unresolved: &[String],
    ) -> drasi_contracts::Fingerprints {
        crate::config::fingerprints(
            &self.configuration,
            self.fingerprint_version,
            configuration,
            unresolved,
        )
    }

    /// The sites a provider of this kind has: only itself.
    pub fn kind_sites(&self) -> drasi_contracts::KindSites {
        drasi_contracts::KindSites::default().with_slots(std::iter::empty::<String>())
    }

    /// Checks the declaration's identity, protocol, configuration and limits.
    ///
    /// # Errors
    ///
    /// Returns an error describing the first violation.
    pub fn validate(&self, plugin: &PluginIdentity) -> anyhow::Result<()> {
        self.implementation.validate()?;
        self.implementation.kind_as(self.role.role())?;
        anyhow::ensure!(
            self.implementation.plugin.as_ref() == Some(plugin),
            "provider factory plugin provenance mismatch"
        );
        drasi_contracts::check_package_role(&plugin.id, &self.implementation.name, self.role)?;
        anyhow::ensure!(
            self.protocol_version == provider_protocol_version(self.role),
            "provider factory {} implements {} protocol {} but this SDK supports {}",
            self.implementation.name,
            self.role,
            self.protocol_version,
            provider_protocol_version(self.role)
        );
        anyhow::ensure!(
            self.configuration_version > 0,
            "invalid provider configuration version"
        );
        match (self.role, self.max_concurrency) {
            (ResourceRole::StateStore, Some(_)) => anyhow::bail!(
                "state store factory {} declares a request concurrency; state stores have none",
                self.implementation.name
            ),
            (ResourceRole::StateStore, None) => {}
            (_, concurrency) => anyhow::ensure!(
                concurrency
                    .is_some_and(|requests| (1..=MAX_PROVIDER_CONCURRENCY).contains(&requests)),
                "provider concurrency must be 1..={MAX_PROVIDER_CONCURRENCY}"
            ),
        }
        {
            let expected = Self::role_provides(self.role).provides;
            let declared = &self.kind_capabilities.provides;
            anyhow::ensure!(
                declared.len() == expected.len()
                    && expected.iter().all(|claim| declared.contains(claim)),
                "provider factory {} must provide exactly {} as a {} kind",
                self.implementation.name,
                expected
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" and "),
                self.role
            );
        }
        anyhow::ensure!(self.fingerprint_version > 0, "invalid fingerprint version");
        self.kind_capabilities
            .validate(&self.kind_sites())
            .with_context(|| {
                format!(
                    "provider factory {} declares invalid capability lists",
                    self.implementation.name
                )
            })?;
        self.configuration.validate_definition()?;
        crate::config::ensure_camel_case(&self.configuration)?;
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

/// What a component factory declares: its implementation, role,
/// configuration, ports, reaction completion and capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryMetadata {
    /// The implementation the factory constructs.
    pub implementation: ImplementationIdentity,
    /// The execution role of its components.
    pub role: ComponentRole,
    /// The version of the configuration schema.
    pub configuration_version: u32,
    /// The published configuration schema.
    pub configuration: PublishedSchema,
    /// The default data ports.
    pub ports: Vec<PortDescriptor>,
    /// What a reaction's successful handle means; reactions only.
    pub completion: Option<ReactionCompletion>,
    /// The declared capabilities.
    pub capabilities: Capabilities,
    /// The kind's four lists of claims: what every instance provides and
    /// requires, and what an instance may provide or require depending on
    /// its configuration. Every declaration stays within them.
    #[serde(
        default,
        skip_serializing_if = "drasi_contracts::KindCapabilities::is_empty"
    )]
    pub kind_capabilities: drasi_contracts::KindCapabilities,
    /// The version of the kind's fingerprints. Raise it only when the
    /// meaning of the fingerprints changes: a changed version is a state
    /// change of every instance.
    #[serde(default = "default_fingerprint_version")]
    pub fingerprint_version: u32,
}

fn default_fingerprint_version() -> u32 {
    1
}

/// Returns version `1` of the implementation `name`. It is validated, with the rest
/// of the factory's metadata, when the plugin definition is built.
pub fn implementation(name: impl Into<std::sync::Arc<str>>) -> ImplementationIdentity {
    ImplementationIdentity {
        name: name.into(),
        version: "1".into(),
        plugin: None,
    }
}

/// Returns a data port carrying graph changes, with default pipe requirements.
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
/// implementation and of its configuration schema, publishes the field/type
/// contract of `configuration` (the factory's `Factory::configuration`), the
/// conventional graph-change ports and no capabilities;
/// [`Self::with_capabilities`] and [`Self::with_ports`] replace those. The
/// identity, configuration and ports are validated when the plugin
/// definition is built.
impl FactoryMetadata {
    /// Returns a source with one output port, `out`.
    pub fn source(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: &crate::config::Schema,
    ) -> Self {
        Self::declare(
            implementation,
            ComponentRole::Source,
            configuration,
            vec![graph_change_port(PortId::output(), PortDirection::Output)],
            None,
        )
    }

    /// Returns a reaction with one input port, `in`, that acknowledges delivery as
    /// `completion` declares.
    pub fn reaction(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: &crate::config::Schema,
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

    /// Returns a continuous model with one input port, `in`, and one output port, `out`.
    pub fn continuous_model(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: &crate::config::Schema,
    ) -> Self {
        Self::declare(
            implementation,
            ComponentRole::ContinuousModel,
            configuration,
            vec![
                graph_change_port(PortId::input(), PortDirection::Input),
                graph_change_port(PortId::output(), PortDirection::Output),
            ],
            None,
        )
    }

    /// Returns a service: no data ports.
    pub fn service(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: &crate::config::Schema,
    ) -> Self {
        Self::declare(
            implementation,
            ComponentRole::Service,
            configuration,
            Vec::new(),
            None,
        )
    }

    fn declare(
        implementation: impl Into<std::sync::Arc<str>>,
        role: ComponentRole,
        configuration: &crate::config::Schema,
        ports: Vec<PortDescriptor>,
        completion: Option<ReactionCompletion>,
    ) -> Self {
        Self {
            implementation: self::implementation(implementation),
            role,
            configuration_version: 1,
            configuration: configuration.published(),
            ports,
            completion,
            capabilities: Capabilities::default(),
            kind_capabilities: drasi_contracts::KindCapabilities::default(),
            fingerprint_version: default_fingerprint_version(),
        }
    }

    /// Replaces the kind's four lists of claims.
    pub fn with_kind_capabilities(
        mut self,
        capabilities: drasi_contracts::KindCapabilities,
    ) -> Self {
        self.kind_capabilities = capabilities;
        self
    }

    /// Sets the version of the kind's fingerprints.
    pub fn with_fingerprint_version(mut self, version: u32) -> Self {
        self.fingerprint_version = version;
        self
    }

    /// Replaces the declared capabilities.
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Declares that the records of every declared output carry
    /// `namespace` ([`Capabilities::record_namespaces`]). Call it after
    /// [`Self::with_ports`] and [`Self::with_capabilities`].
    pub fn with_record_namespace(
        mut self,
        namespace: drasi_contracts::definition::RecordNamespace,
    ) -> Self {
        for port in &self.ports {
            if port.direction() == PortDirection::Output {
                self.capabilities
                    .record_namespaces
                    .insert(port.id().clone(), namespace);
            }
        }
        self
    }

    /// Replaces the conventional ports.
    pub fn with_ports(mut self, ports: Vec<PortDescriptor>) -> Self {
        self.ports = ports;
        self
    }
}

impl FactoryMetadata {
    /// Returns the descriptor of a component with this factory's ports, including
    /// the Host-added bootstrap ports.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid descriptor.
    pub fn descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        let mut ports = self.ports.clone();
        ports.extend(self.bootstrap_ports()?);
        self.descriptor_with_ports(id, ports)
    }

    /// Returns the descriptor without the host-added bootstrap ports. Plugins may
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
        if self.capabilities.continuous_query {
            descriptor = descriptor.with_continuous_query();
        }
        if let Some(progress) = self.capabilities.output_progress {
            descriptor = descriptor.with_output_progress(progress);
        }
        match &self.implementation.plugin {
            Some(plugin) => Ok(descriptor.with_plugin_identity(plugin.clone())?),
            None => Ok(descriptor),
        }
    }

    /// Returns the graph bootstrap ports the host adds to every instance. A source
    /// relays its subscribers' sessions from an optional provider on
    /// [`BOOTSTRAP_INPUT_PORT`] and serves them on [`BOOTSTRAP_OUTPUT_PORT`]. A
    /// continuous model declaring provider bootstrap reads its snapshot from its
    /// inputs' bootstrap outputs, or from a local provider, on
    /// [`BOOTSTRAP_INPUT_PORT`]. A continuous model serving output snapshots serves
    /// its committed output to downstream subscribers' sessions on
    /// [`BOOTSTRAP_OUTPUT_PORT`]. A reaction reads the starting state of each
    /// of its `snapshot_inputs` on a bootstrap input for that port
    /// ([`BOOTSTRAP_INPUT_PORT`] when it declares one, else
    /// `bootstrap.<port>`). Plugins never declare bootstrap ports.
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
            ComponentRole::ContinuousModel => {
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
            ComponentRole::Reaction => {
                let single = self.capabilities.snapshot_inputs.len() == 1;
                self.capabilities
                    .snapshot_inputs
                    .iter()
                    .map(|input| {
                        let data = self
                            .ports
                            .iter()
                            .find(|p| p.id() == input && p.direction() == PortDirection::Input)
                            .ok_or_else(|| {
                                anyhow::anyhow!("snapshot input {input} is not a data input")
                            })?;
                        let id = if single {
                            BOOTSTRAP_INPUT_PORT.to_owned()
                        } else {
                            format!("{BOOTSTRAP_INPUT_PORT}.{input}")
                        };
                        Ok(PortDescriptor::bootstrap(
                            PortId::try_new(id)?,
                            PortDirection::Input,
                            data.schema().clone(),
                            drasi_contracts::PipeRequirements::default(),
                        )
                        .for_data_port(input.clone()))
                    })
                    .collect::<anyhow::Result<_>>()?
            }
            _ => Vec::new(),
        })
    }

    /// The slots a graph binds resources to for this factory's instances,
    /// from its declared services: `admission`, `source_progress`,
    /// `input_progress`, `identity`, `delivery`, `output_snapshots`, `state`
    /// and `processing`.
    pub fn slots(&self) -> BTreeSet<&'static str> {
        let c = &self.capabilities;
        let services = &c.services;
        let mut slots = BTreeSet::new();
        for (slot, declared) in [
            ("admission", services.source_admission),
            ("source_progress", services.source_progress),
            (
                "input_progress",
                services.delivery_reaction.is_none()
                    && c.committed_input_progress.is_none()
                    && (self.role == ComponentRole::ContinuousModel
                        || (self.role == ComponentRole::Reaction
                            && self.completion == Some(ReactionCompletion::Handled))),
            ),
            (
                "identity",
                services.activation_credentials || services.credentials,
            ),
            ("delivery", services.delivery_reaction.is_some()),
            ("output_snapshots", services.output_snapshot_reads),
            ("state", services.component_state),
            ("processing", c.indexed_processing),
        ] {
            if declared {
                slots.insert(slot);
            }
        }
        slots
    }

    /// Checks that each output of `declaration` that relays its input's
    /// starting state is a state projection of that input
    /// ([`Capabilities::output_projections`]).
    ///
    /// # Errors
    ///
    /// Returns the first relay the kind does not project.
    pub fn relays_starting_state(
        &self,
        declaration: &drasi_contracts::InstanceDeclaration,
    ) -> anyhow::Result<()> {
        for (output, input) in &declaration.relations.relayed_starting_state {
            anyhow::ensure!(
                self.capabilities.output_projections.get(output) == Some(input),
                "output {output} relays the starting state of input {input}, which is not one \
                 of its declared state projections"
            );
        }
        Ok(())
    }

    /// The sites an instance of this kind has: its data ports and its slots.
    pub fn kind_sites(&self) -> drasi_contracts::KindSites {
        let mut sites = drasi_contracts::KindSites::default().with_slots(self.slots());
        for port in &self.ports {
            match port.direction() {
                PortDirection::Output => sites.outputs.insert(port.id().clone()),
                PortDirection::Input => sites.inputs.insert(port.id().clone()),
            };
        }
        sites
    }

    /// Whether this factory's instances are Continuous Queries.
    pub fn is_continuous_query(&self) -> bool {
        self.capabilities.continuous_query
    }

    /// Checks the declaration against the plugin identity and its schemas.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid identity, configuration, port or
    /// capability declaration.
    pub fn validate(
        &self,
        plugin: &PluginIdentity,
        schemas: &[SchemaDescriptor],
    ) -> anyhow::Result<()> {
        self.implementation.validate()?;
        self.implementation.kind_as(self.role)?;
        anyhow::ensure!(
            self.implementation.plugin.as_ref() == Some(plugin),
            "factory plugin provenance does not match its manifest"
        );
        drasi_contracts::check_package_role(&plugin.id, &self.implementation.name, self.role)?;
        anyhow::ensure!(
            self.configuration_version > 0,
            "invalid configuration version"
        );
        self.configuration.validate_definition()?;
        crate::config::ensure_camel_case(&self.configuration).with_context(|| {
            format!(
                "factory {} publishes an invalid configuration",
                self.implementation.name
            )
        })?;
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
                ComponentRole::ContinuousModel => inputs > 0 && outputs > 0,
                ComponentRole::Reaction => inputs > 0 && outputs == 0,
                ComponentRole::Service => inputs == 0 && outputs == 0,
                // Plugins publish bootstrap providers as bootstrap factories.
                ComponentRole::BootstrapProvider => false,
            },
            "unsupported role or incompatible ports"
        );
        anyhow::ensure!(
            !self.capabilities.continuous_query || self.role == ComponentRole::ContinuousModel,
            "factory declares a Continuous Query, which its {:?} role cannot be",
            self.role
        );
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
                    ComponentRole::Reaction | ComponentRole::ContinuousModel
                ),
            "binding inputs requires a reaction or continuous model"
        );
        anyhow::ensure!(
            !c.input_binding_updates
                || matches!(
                    self.role,
                    ComponentRole::Reaction | ComponentRole::ContinuousModel
                ),
            "input-binding updates require a reaction or continuous model"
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
            !c.update_modes.contains(&ComponentUpdateMode::Recreate),
            "update modes list the live boundaries (InPlace, Restart); Recreate is always \
             possible and is not listed"
        );
        anyhow::ensure!(
            c.management != c.update_modes.is_empty(),
            "management must be declared exactly with a Pause or Stop update boundary"
        );
        anyhow::ensure!(
            !c.indexed_processing
                || (self.role == ComponentRole::ContinuousModel && !c.transactional),
            "indexed processing requires a non-participant continuous model"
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
            "a continuous model declares at most one bootstrap input profile"
        );
        if let Some(input) = c
            .quiescent_bootstrap
            .as_ref()
            .or(c.bounded_bootstrap.as_ref())
        {
            anyhow::ensure!(
                self.role == ComponentRole::ContinuousModel
                    && !c.transactional
                    && !c.indexed_processing
                    && self.ports.iter().any(|port| {
                        port.direction() == PortDirection::Input && port.id() == input
                    }),
                "volatile bootstrap requires a non-indexed, non-participant continuous model input"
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
        for port in c.record_namespaces.keys() {
            anyhow::ensure!(
                self.ports
                    .iter()
                    .any(|p| p.id() == port && p.direction() == PortDirection::Output),
                "record namespace port {port} is not a declared output port"
            );
        }
        anyhow::ensure!(
            !c.query_observations
                || (self.role == ComponentRole::ContinuousModel && c.output_queries.len() == 1),
            "query observations require one registered query output on a continuous model"
        );
        anyhow::ensure!(
            !c.query_recovery_views || c.query_observations,
            "query recovery views require canonical query observations"
        );
        anyhow::ensure!(
            !(c.continuations || c.wakeups || c.transactional)
                || self.role == ComponentRole::ContinuousModel,
            "continuous model capability on another role"
        );
        anyhow::ensure!(
            !c.startup_continuation || c.continuations,
            "startup continuation requires continuous model continuations"
        );
        c.services.validate(self, outputs)?;
        anyhow::ensure!(self.fingerprint_version > 0, "invalid fingerprint version");
        self.kind_capabilities
            .validate(&self.kind_sites())
            .context("the factory declares invalid capability lists")?;
        anyhow::ensure!(!c.transactional || (inputs == 1 && outputs == 1
            && !c.wakeups && !c.continuations && !c.control && !c.readiness),
            "transaction participants must be linear and cannot own control, wakeups or continuations");
        Ok(())
    }

    /// Checks that a constructed component's descriptor matches this factory's
    /// contract.
    ///
    /// # Errors
    ///
    /// Returns an error for a different ID, ports, plugin identity, Continuous
    /// Query declaration or output progress.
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
            !descriptor.is_continuous_query() || self.is_continuous_query(),
            "component claims to be a Continuous Query, which its factory does not declare"
        );
        anyhow::ensure!(
            descriptor.output_progress().is_none()
                || descriptor.output_progress() == self.capabilities.output_progress,
            "component claims unsupported output progress"
        );
        Ok(())
    }
}

/// A plugin's base manifest: its ABI and wire versions, identity, factories
/// and schemas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMetadata {
    /// The plugin ABI version, [`abi::ABI_VERSION`].
    pub abi_version: String,
    /// The payload wire version, [`abi::WIRE_VERSION`].
    pub wire_version: u32,
    /// The plugin's identity.
    pub plugin: PluginIdentity,
    /// The component factories.
    pub factories: Vec<FactoryMetadata>,
    /// Every record schema the plugin's ports use.
    pub schemas: Vec<SchemaDescriptor>,
}

impl PluginMetadata {
    /// Validates the base manifest. Export/load must also validate extension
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
    use crate::config::ValueType;
    use serde_json::json;

    /// Any continuous model may declare a port with query reads; it is not a
    /// query's alone.
    #[test]
    fn a_continuous_model_that_is_not_a_query_may_declare_query_reads() -> anyhow::Result<()> {
        let schema = drasi_contracts::GraphChangeCodec::schema();
        let plugin = PluginIdentity {
            id: "query-reads-test".into(),
            version: "1".into(),
        };
        let mut metadata = FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "test.continuous-model/served-view",
                "1",
            )?,
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: PublishedSchema::from_fields([]),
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
                output_queries: vec![PortId::try_new("out")?],
                ..Default::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        };
        metadata.implementation.plugin = Some(plugin.clone());
        assert!(!metadata.is_continuous_query());
        metadata.validate(&plugin, &[schema.descriptor().clone()])?;
        Ok(())
    }

    /// A package named for a role provides kinds of that role only, whichever
    /// kind of factory declares them; a package that carries no role provides
    /// kinds of any role.
    #[test]
    fn a_factory_is_refused_in_a_package_named_for_another_role() -> anyhow::Result<()> {
        let identity = |package: &str| PluginIdentity {
            id: package.into(),
            version: "1".into(),
        };
        let schema = drasi_contracts::GraphChangeCodec::schema();
        let component = |package: &str| {
            let plugin = identity(package);
            let mut metadata = FactoryMetadata {
                implementation: implementation("test.source/feed"),
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: PublishedSchema::from_fields([]),
                ports: vec![graph_change_port(PortId::output(), PortDirection::Output)],
                completion: None,
                capabilities: Capabilities::default(),
                kind_capabilities: Default::default(),
                fingerprint_version: 1,
            };
            metadata.implementation.plugin = Some(plugin.clone());
            metadata.validate(&plugin, &[schema.descriptor().clone()])
        };
        let provider = |package: &str| {
            let plugin = identity(package);
            let mut metadata = ProviderFactoryMetadata::new(
                implementation("test.secret-store/vault"),
                ResourceRole::SecretStore,
                1,
                &crate::config::Schema::new([]),
            );
            metadata.implementation.plugin = Some(plugin.clone());
            metadata.validate(&plugin)
        };
        let bootstrap = |package: &str| {
            let plugin = identity(package);
            let mut metadata = crate::bootstrap::BootstrapFactoryMetadata::new(
                "test.bootstrap-provider/snapshot",
                &crate::config::Schema::new([]),
            );
            metadata.implementation.plugin = Some(plugin.clone());
            metadata.validate(&plugin)
        };
        // Named for the kind's own role, or for none.
        for package in ["drasi-source-feed", "drasi-feed", "feed-test"] {
            component(package)?;
        }
        for package in ["drasi-secret-store-vault", "drasi-vault"] {
            provider(package)?;
        }
        for package in ["drasi-bootstrap-provider-snapshot", "drasi-snapshot"] {
            bootstrap(package)?;
        }
        // Named for another role.
        for (refused, named, role) in [
            (component("drasi-reaction-feed"), "reaction", "source"),
            (provider("drasi-source-vault"), "source", "secret store"),
            (
                bootstrap("drasi-source-snapshot"),
                "source",
                "bootstrap provider",
            ),
        ] {
            let message = match refused {
                Ok(()) => anyhow::bail!("a {role} kind is accepted in a {named} package"),
                Err(error) => error.to_string(),
            };
            assert!(
                message.contains(&format!("is named for the {named} role"))
                    && message.contains(&format!("provides the {role} kind")),
                "{message}"
            );
        }
        Ok(())
    }

    #[test]
    fn optional_processing_capabilities_require_matching_contracts() -> anyhow::Result<()> {
        let schema = drasi_contracts::GraphChangeCodec::schema();
        let plugin = PluginIdentity {
            id: "startup-continuation-test".into(),
            version: "1".into(),
        };
        let mut metadata = FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "test.continuous-model/recovered",
                "1",
            )?,
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: PublishedSchema::from_fields([]),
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
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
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
        let schema = PublishedSchema::from_fields([
            ("stream", ValueType::String, true),
            ("count", ValueType::Integer, false),
        ]);
        assert!(!schema.allow_additional);
        assert_eq!(schema.fields["stream"].value_type, ValueType::String);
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

/// Returns whether a version follows the binary header rule: the same major
/// and minor before 1.0, afterwards the same major with an older or equal
/// minor.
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
