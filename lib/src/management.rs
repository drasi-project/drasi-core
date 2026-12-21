// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Desired-configuration management and the host-supplied storage contracts.
//!
//! Every initialized [`crate::DrasiLib`] has a configuration owner that keeps
//! the accepted desired configuration ([`DesiredInstance`]) in a
//! [`ConfigurationStore`]; the default is the instance's private memory store.
//! Changes are accepted with an expected revision and an idempotency request
//! ID, and return an [`AcceptanceReceipt`]: accepted, not ready. The graph
//! then reconciles towards the accepted configuration;
//! [`crate::DrasiLib::management_status`] reports how far it got.
//!
//! The embedding host supplies the component factories
//! ([`crate::DrasiLibBuilder::with_component_factories`]), resource resolution
//! ([`ManagementResourceResolver`],
//! [`crate::DrasiLibBuilder::with_management_resources`]) and durable storage
//! ([`crate::DrasiLibBuilder::with_configuration_store`]); plugin loading
//! stays outside DrasiLib.

pub(crate) mod apply;
pub(crate) use apply::DefinitionRequest;
pub use apply::{ApplyMode, ApplyOptions, ApplyOutcome, PermanentValues};
mod store;
pub use store::persistent_configuration_claims;
pub(crate) use store::StoreFacts;
pub use store::{
    AcceptanceReceipt, AcceptedComponentCreation, AcceptedComponentIdentity,
    CommittedConfiguration, ComponentIdAllocation, ConfigurationSeed, ConfigurationSession,
    ConfigurationSnapshotSummary, ConfigurationStore, InitialConfiguration, ManagementError,
};
mod authoring;
mod change;
mod change_source;
pub(crate) mod creation;
pub(crate) use change_source::ConfigurationJournal;
pub use change_source::{
    ConfigurationChangesSource, ConfigurationChangesSourceFactory, CONFIGURATION_CHANGES_KIND,
};
#[cfg(feature = "test-support")]
pub mod intents;
pub use change::{apply_change, configuration_records, diff, diff_in_run};
pub(crate) mod hosted;
pub use hosted::HostChange;
pub mod journal;
pub use journal::{configuration_change, StoredConfiguration};
pub(crate) mod memory;
pub use authoring::{ConfigurationRequest, NewComponentDefinition};
mod transitions;
pub use transitions::{validate_recovery_resource_changes, RecoveryTransitionRequired};
mod pruning;
pub use pruning::{
    resource_owner_id, KeptReason, Orphan, OrphanLocation, OrphanOutcome, PruningPhase,
    PruningStatus, StoreListing,
};
mod runtime;
pub(crate) use runtime::{AuthoringOperation, Management};
mod declarations;
pub mod isolation;
mod record;
pub(crate) use record::{authored_input, provider_dependencies, provider_resource};
pub use record::{
    AuthoredField, AuthoredInput, ComponentBindings, ComponentRecord, ConfigurationRecord,
    ConnectionSetting, GeneratedFor, IdentityBinding, InputField, ReferenceAddress, ReferenceSite,
    ResourceOrigin, ResourceSetting,
};
pub(crate) mod references;
pub(crate) mod seed;
pub use seed::SeedOutcome;
pub(crate) mod temporary;
mod updates;
pub use updates::{
    AcceptedComponentUpdate, AcceptedDirective, ComponentUpdateCompletion,
    ComponentUpdateDefinition, DirectiveAction,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
pub(crate) use runtime::{compose_definition, equivalent};
use serde::{Deserialize, Deserializer, Serialize};

use crate::graph::{
    ComponentId, ComponentName, ConfigurationValue, DesiredTopology, FactoryRegistry,
    ResourceEntry, ResourceHandle, ResourceId, ResourceSpecification,
};
use drasi_contracts::definition::{
    ComponentEntry, Defaults, InstanceSettings, IsolationGroup, ParameterDefinition, ResourceRole,
    RoleSection,
};

/// A new component for the partial edits ([`crate::DrasiLib::create_managed_component`],
/// [`ConfigurationRequest::additions`]): a definition's component entry (7.1)
/// under its name, in its role section, so that a partial edit and a
/// definition share one authoring type. It is applied as a merge of that one
/// entry (7.1, 7.8): its inputs, store and identity may name the instance's
/// components, stores and providers. An addition is a new component: a name
/// the instance has is refused.
///
/// Management assigns the component's UUID, unless the entry gives an `id`
/// the instance allows, and commits it with the request receipt before any
/// factory runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentDefinition {
    /// The section that declares the component, which its kind's role must
    /// match.
    pub section: RoleSection,
    /// The component's case-sensitive name, unique in the instance.
    pub name: ComponentName,
    /// The component as a definition writes it.
    pub entry: ComponentEntry,
}

/// The stored format of [`DesiredInstance`] this release reads and writes.
///
/// Earlier formats, which held separate source and reaction records, are
/// refused, not migrated.
pub const DESIRED_INSTANCE_VERSION: u32 = 3;

/// A stored desired configuration uses a format this release does not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "unsupported desired instance version {}; this release reads version {DESIRED_INSTANCE_VERSION}. \
     Configuration written by earlier releases, including their source and reaction records, \
     is not migrated: use fresh configuration and state without deleting the old data",
    found.map_or_else(|| "(missing)".to_owned(), |version| version.to_string())
)]
pub struct UnsupportedDesiredInstanceVersion {
    /// The version the record declares, if it declares one.
    pub found: Option<u64>,
}

/// Declaratively managed components in a DrasiLib instance. A query is stored
/// as a component like any other continuous model. Instance-provided services are
/// not reconstruction recipes.
///
/// Decoding checks [`DESIRED_INSTANCE_VERSION`] before any other field, so a
/// record in another format fails with [`UnsupportedDesiredInstanceVersion`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DesiredInstance {
    /// The stored format version; always [`DESIRED_INSTANCE_VERSION`].
    pub version: u32,
    /// The desired components, resources and connections.
    pub topology: DesiredTopology,
    /// The declared stores, secret stores and identity providers, as
    /// authored; at most one per section and name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<DesiredProvider>,
    /// The authored `defaults`, in normal form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<Defaults>,
    /// The authored `instance` settings, in normal form: without `id`, which
    /// is the instance's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceSettings>,
    /// The declared parameters. The values of a run are never stored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, ParameterDefinition>,
    /// The declared isolation groups, as authored (4.6).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub isolation: BTreeMap<String, IsolationGroup>,
    /// The facts only configuration needs, keyed by the topology's
    /// components and resources; the running graph never receives them.
    #[serde(default, skip_serializing_if = "ConfigurationRecord::is_empty")]
    pub configuration: ConfigurationRecord,
}

/// A declared store, secret store or identity provider, as authored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredProvider {
    /// The entry's name, its identity within its section.
    pub name: String,
    /// The section that declares it.
    pub role: ResourceRole,
    /// The provider factory kind, `drasi.state-store/memory`, or the role's
    /// application kind (`drasi.<role>/application`).
    pub kind: String,
    /// The provider factory version the host resolved; none for a memory or
    /// application store or provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The author's free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `Some(true)` for a store that asks for a private, empty location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<bool>,
    /// An identity provider's operator-fixed properties.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, String>,
    /// The provider's settings as written; references stay unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<BTreeMap<Arc<str>, ConfigurationValue>>,
    /// The host that declared it, for a host-owned store or provider (4.7):
    /// a stored fact, never authored. None for one of the author's
    /// configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

impl<'de> Deserialize<'de> for DesiredInstance {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        const FIELDS: &[&str] = &[
            "version",
            "topology",
            "providers",
            "defaults",
            "instance",
            "parameters",
            "isolation",
            "configuration",
        ];

        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = DesiredInstance;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a desired instance record")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                use serde::de::Error;
                let unsupported =
                    |found| A::Error::custom(UnsupportedDesiredInstanceVersion { found });
                // Records are written with their version first, so an earlier
                // format is refused before any of its other fields is decoded.
                let mut version = None;
                let mut topology = None;
                let mut providers = None;
                let mut defaults = None;
                let mut instance = None;
                let mut parameters = None;
                let mut isolation = None;
                let mut configuration = None;
                let mut unknown = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" => {
                            let found = map.next_value::<u64>()?;
                            if found != u64::from(DESIRED_INSTANCE_VERSION) {
                                return Err(unsupported(Some(found)));
                            }
                            version = Some(DESIRED_INSTANCE_VERSION);
                        }
                        "topology" if topology.is_none() => topology = Some(map.next_value()?),
                        "providers" if providers.is_none() => providers = Some(map.next_value()?),
                        "defaults" if defaults.is_none() => defaults = Some(map.next_value()?),
                        "instance" if instance.is_none() => instance = Some(map.next_value()?),
                        "parameters" if parameters.is_none() => {
                            parameters = Some(map.next_value()?)
                        }
                        "isolation" if isolation.is_none() => isolation = Some(map.next_value()?),
                        "configuration" if configuration.is_none() => {
                            configuration = Some(map.next_value()?)
                        }
                        "topology" | "providers" | "defaults" | "instance" | "parameters"
                        | "isolation" | "configuration" => {
                            return Err(A::Error::custom(format!("duplicate field `{key}`")));
                        }
                        _ => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                            unknown.get_or_insert(key);
                        }
                    }
                }
                let version = version.ok_or_else(|| unsupported(None))?;
                if let Some(key) = unknown {
                    return Err(A::Error::unknown_field(&key, FIELDS));
                }
                Ok(DesiredInstance {
                    version,
                    topology: topology.ok_or_else(|| A::Error::missing_field("topology"))?,
                    providers: providers.unwrap_or_default(),
                    defaults: defaults.unwrap_or_default(),
                    instance: instance.unwrap_or_default(),
                    parameters: parameters.unwrap_or_default(),
                    isolation: isolation.unwrap_or_default(),
                    configuration: configuration.unwrap_or_default(),
                })
            }
        }

        deserializer.deserialize_struct("DesiredInstance", FIELDS, Visitor)
    }
}

impl Default for DesiredInstance {
    // INVARIANT: instance graph identity; empty component definition
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            version: DESIRED_INSTANCE_VERSION,
            providers: Vec::new(),
            defaults: None,
            instance: None,
            parameters: BTreeMap::new(),
            isolation: BTreeMap::new(),
            configuration: ConfigurationRecord::default(),
            topology: crate::graph::Graph::empty(
                crate::graph::instance::components::INSTANCE_GRAPH_ID,
            )
            .expect("instance graph identity")
            .snapshot()
            .select(crate::graph::GraphSelection::All)
            .expect("empty component definition"),
        }
        .normalized()
        .expect("empty managed component definition")
    }
}

impl From<DesiredTopology> for DesiredInstance {
    fn from(mut topology: DesiredTopology) -> Self {
        topology.graph_id = crate::graph::instance::components::INSTANCE_GRAPH_ID.into();
        Self {
            version: DESIRED_INSTANCE_VERSION,
            topology,
            providers: Vec::new(),
            defaults: None,
            instance: None,
            parameters: BTreeMap::new(),
            isolation: BTreeMap::new(),
            configuration: ConfigurationRecord::default(),
        }
    }
}

impl DesiredInstance {
    /// Validates reconstructibility and canonicalizes declaration ordering
    /// without invoking factories or providers.
    ///
    /// Hosts seeding a configuration store must store this form, the one
    /// desired-state acceptance stores.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidConfig`] if the configuration is
    /// not reconstructible or inconsistent.
    pub fn normalized(self) -> crate::error::Result<Self> {
        runtime::normalize(self).map_err(crate::DrasiError::invalid_config_cause)
    }
}

/// Resolves persisted resource entries into resource handles for the graph.
///
/// Every resolver resolves the shared entry kinds it supports and refuses any
/// other kind by its name ([`ResourceEntry::kind_name`]), including the kinds
/// only DrasiLib resolves ([`ResourceEntry::resolved_by_drasi_lib`]).
///
/// Implementations keep plugin loading, secret and backend-specific policy
/// outside DrasiLib. Successful resources transfer
/// the declared cleanup ownership to the graph. Replacements are constructed
/// only after the graph releases the prior owner. Resolution is cancellation-safe
/// and bounded by the instance's resource-construction deadline (30 seconds by
/// default); partial acquisitions must be
/// released if the resolver fails or its future is dropped.
#[async_trait]
pub trait ManagementResourceResolver: Send + Sync {
    /// Assesses an explicit provider recipe change that replaces live users.
    ///
    /// This is the provider owner's pure configuration assessment, not permission
    /// from its subscribers. Both topologies include the provider's prerequisites.
    /// A resolver plans an entry built from a provider factory from the change
    /// of its fingerprints ([`crate::graph::resource_update_plan`]). DrasiLib
    /// accepts only `Recreate` with `Preserve`: reconciliation retires old users
    /// and ownership before constructing the accepted target, and the users
    /// keep their state. A plan that does not preserve data (a state change of
    /// a store) is refused, so it needs the `retire` directive. Borrowed
    /// providers cannot be updated through this contract. The separate
    /// `validate_transition` recovery-domain policy still applies.
    ///
    /// # Errors
    ///
    /// The default implementation refuses every update.
    fn plan_update(
        &self,
        resource: &ResourceId,
        _previous: &DesiredTopology,
        _desired: &DesiredTopology,
    ) -> anyhow::Result<crate::graph::ComponentUpdatePlan> {
        anyhow::bail!("resource {resource} owner does not support live recipe updates")
    }

    /// Validates a desired-topology change before it is accepted.
    ///
    /// It runs also when old resources could not be reconstructed. Resolvers
    /// offering persistent processing services must protect their recovery
    /// domains; wrappers must forward this policy. Never assume that a missing
    /// live handle means storage is empty. The default accepts every change.
    fn validate_transition(
        &self,
        _previous: &DesiredTopology,
        _desired: &DesiredTopology,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    /// The store objects this resolver supplies, by name, with what each
    /// provides at itself (a store's durability mapped to `persistence`): an
    /// `indexes` entry naming a host instance, which is what a definition's
    /// `drasi.state-store/application` store compiles to. A start refuses a
    /// configuration with an application store that neither this resolver
    /// nor the builder's state stores supply (R3). The default supplies
    /// none; wrappers must forward it.
    fn application_stores(&self) -> BTreeMap<String, Vec<drasi_contracts::Claim>> {
        BTreeMap::new()
    }

    /// Constructs the resource for `specification` from its persisted
    /// resource `entry`.
    async fn resolve(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle>;

    /// Constructs a resource that depends on other resources.
    ///
    /// `dependencies` holds the handles of the resource's declared
    /// prerequisites. The default delegates to [`Self::resolve`] when there are
    /// none and fails otherwise.
    async fn resolve_with_dependencies(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        anyhow::ensure!(
            dependencies.is_empty(),
            "resource resolver does not support dependencies"
        );
        self.resolve(instance_id, graph_id, specification, entry)
            .await
    }
}

/// Returns a resource constructor that resolves an entry through `resolver` later.
///
/// Nothing is acquired now: the graph constructs the resource after its
/// dependencies exist and previous owners have completed cleanup.
pub fn resource_constructor(
    resolver: Arc<dyn ManagementResourceResolver>,
    instance_id: impl Into<String>,
    graph_id: impl Into<String>,
    specification: ResourceSpecification,
    entry: ResourceEntry,
) -> Arc<dyn crate::graph::ResourceConstructor> {
    Arc::new(runtime::ManagedResource {
        resolver,
        instance_id: instance_id.into(),
        graph_id: graph_id.into(),
        specification,
        entry,
        temporary: None,
        graph: None,
        application_stores: None,
    })
}

/// A resolver's refusal of a resource entry whose kind it does not resolve.
///
/// Resolvers return it inside their `anyhow` error so callers can match the
/// refused kind with `downcast_ref`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", unsupported_message(.kind, *.resolved_by_drasi_lib))]
pub struct UnsupportedResourceEntry {
    /// The refused kind ([`ResourceEntry::kind_name`]).
    pub kind: String,
    /// Whether the kind is one DrasiLib resolves itself.
    pub resolved_by_drasi_lib: bool,
}

impl UnsupportedResourceEntry {
    /// The refusal of `entry`'s kind.
    pub fn new(entry: &ResourceEntry) -> Self {
        Self {
            kind: entry.kind_name().to_owned(),
            resolved_by_drasi_lib: entry.resolved_by_drasi_lib(),
        }
    }
}

fn unsupported_message(kind: &str, resolved_by_drasi_lib: bool) -> String {
    if resolved_by_drasi_lib {
        format!("resource entry kind `{kind}` is resolved by DrasiLib, not by a host resolver")
    } else {
        format!("this resolver does not resolve resource entries of kind `{kind}`")
    }
}

/// The default resource resolver: it resolves nothing, so a definition that
/// needs a resource fails to construct.
#[derive(Default)]
pub struct NoManagementResources;

#[async_trait]
impl ManagementResourceResolver for NoManagementResources {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        Err(
            anyhow::Error::new(UnsupportedResourceEntry::new(entry)).context(format!(
                "no resolver supplied for resource {}",
                specification.id
            )),
        )
    }
}

/// Construction and persistence services. An omitted backend selects the
/// instance's private memory store; it does not disable configuration ownership.
pub(crate) struct ManagementOptions {
    pub(crate) factories: FactoryRegistry,
    pub(crate) resources: Arc<dyn ManagementResourceResolver>,
    pub(crate) store: Option<Arc<dyn ConfigurationStore>>,
    /// A session the builder already opened on `store`, to seed it, and the
    /// configuration it loaded.
    pub(crate) session: Option<Arc<dyn ConfigurationSession>>,
    pub(crate) committed: Option<CommittedConfiguration>,
    /// The parameter values of this run; never stored.
    pub(crate) parameters: BTreeMap<String, serde_json::Value>,
    /// The provider factories the host offers, and this run's temporary
    /// content.
    pub(crate) temporary: temporary::TemporaryStores,
    /// What the builder did with the instance's configuration.
    pub(crate) outcome: SeedOutcome,
    /// The constructors of application components.
    pub(crate) applications: crate::application::ApplicationComponents,
    /// The builder's named state stores, which supply the definition's
    /// `drasi.state-store/application` stores of the same names.
    pub(crate) application_stores: runtime::ApplicationStores,
    /// The host that runs the child instances of isolation groups (4.6).
    pub(crate) isolation: Option<Arc<dyn isolation::IsolationHost>>,
    /// The hosts that add components of their own (4.7).
    pub(crate) host_owners: BTreeSet<String>,
    /// Whether a new component without an `id` gets an ID derived from its
    /// state fingerprint and graph facts (7.2).
    pub(crate) predictable_component_ids: bool,
}

impl Default for ManagementOptions {
    fn default() -> Self {
        Self {
            factories: FactoryRegistry::standard(),
            resources: Arc::new(NoManagementResources),
            store: None,
            session: None,
            committed: None,
            parameters: BTreeMap::new(),
            temporary: temporary::TemporaryStores {
                area: None,
                providers: crate::definition::ProviderRegistry::new(),
            },
            outcome: SeedOutcome::NoDefinition,
            applications: Default::default(),
            application_stores: Default::default(),
            isolation: None,
            host_owners: BTreeSet::new(),
            predictable_component_ids: false,
        }
    }
}

/// The state of desired-configuration management.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagementStatus {
    /// The accepted configuration revision this status describes.
    pub revision: u64,
    /// Whether accepted configuration is kept in a persistent store.
    pub persistent: bool,
    /// A newer revision was accepted and is not yet applied.
    pub reconciling: bool,
    /// The last apply or confirmation failure, if any.
    pub error: Option<String>,
    /// The revision's desired topology was applied to the graph.
    pub applied: bool,
    /// The observed graph matches the applied topology: every desired
    /// component and resource is realized in its desired state and no
    /// component update is pending. It does not consider `reconciling`,
    /// `error` or `applied`; [`Self::converged`] combines them.
    pub topology_converged: bool,
    /// Resources whose realization failed, with the failure.
    pub resource_errors: BTreeMap<ResourceId, String>,
}

impl ManagementStatus {
    /// Whether management has fully converged on the current revision: it
    /// is applied, not reconciling a newer one, has no error and no resource
    /// errors, and the topology converged.
    pub fn converged(&self) -> bool {
        !self.reconciling
            && self.error.is_none()
            && self.applied
            && self.topology_converged
            && self.resource_errors.is_empty()
    }
}

/// Options for [`crate::DrasiLib::remove_component`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComponentRemoval {
    /// Idempotency key. A retry with the same ID and options returns the
    /// original receipt; a different operation under the same ID conflicts.
    /// `None` allocates a fresh request ID.
    pub request_id: Option<String>,
    /// Reject the removal unless the accepted configuration is at this revision.
    /// `None` uses the current revision.
    pub expected_revision: Option<u64>,
}

impl crate::DrasiLib {
    /// Removes a component by UUID through the configuration owner and waits
    /// until it has stopped and everything it holds is erased: its stored
    /// state, checkpoints, progress, read positions and recovery metadata,
    /// and the external state its plugin owns.
    ///
    /// Components that other components depend on are rejected, except a
    /// host's own component (4.7): it loses that input in the same change,
    /// and is recreated when it is built and binds its own inputs. Retries with the
    /// same [`ComponentRemoval::request_id`] are safe after success or failure.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized, no source, query
    /// or reaction has this UUID, other components depend on it, the expected
    /// revision is stale, the request ID was used for another operation, or
    /// stopping or erasing fails.
    pub async fn remove_component(
        &self,
        id: &ComponentId,
        removal: ComponentRemoval,
    ) -> crate::Result<AcceptanceReceipt> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .remove_requested(id, removal)
            .await
            .map_err(Into::into)
    }

    /// Accepts component updates and new definitions in one atomic request.
    ///
    /// New definitions omit their UUIDs; management assigns them. A retry with
    /// the same request ID and request returns the original assignments
    /// without recreating members.
    ///
    /// # Errors
    ///
    /// Returns an error if `expected_revision` is not the current revision,
    /// the request ID was used for a different request, a definition or
    /// update is refused, or the configuration store fails. See
    /// [`ManagementError`] for the typed causes.
    pub async fn apply_configuration(
        &self,
        expected_revision: u64,
        request_id: impl Into<String>,
        request: ConfigurationRequest,
    ) -> crate::Result<AcceptanceReceipt> {
        self.management()?
            .apply_configuration(expected_revision, request_id.into(), request)
            .await
            .map_err(Into::into)
    }

    /// Accepts a reconstructible recipe batch whose UUIDs the callback allocates.
    ///
    /// The callback prepares definitions only: component and resource
    /// constructors run after acceptance. Retries with the same request ID
    /// replay the stored allocation, so they get the same UUIDs.
    ///
    /// # Errors
    ///
    /// As for [`apply_configuration`](Self::apply_configuration); also when the
    /// callback fails.
    pub async fn create_managed_components(
        &self,
        expected_revision: u64,
        request_id: impl Into<String>,
        construct: impl FnOnce(&mut crate::graph::ComponentIds) -> crate::graph::GraphResult<DesiredTopology>
            + Send
            + 'static,
    ) -> crate::Result<AcceptanceReceipt> {
        self.management()?
            .accept(
                expected_revision,
                request_id.into(),
                AuthoringOperation::Topology(Box::new(construct)),
            )
            .await
            .map_err(Into::into)
    }

    /// Accepts one reconstructible component definition and assigns its UUID.
    ///
    /// Reusing the request ID with identical input returns the same assigned
    /// UUID, also after the component was removed; it never readmits the
    /// removed component.
    ///
    /// # Errors
    ///
    /// As for [`apply_configuration`](Self::apply_configuration).
    pub async fn create_managed_component(
        &self,
        expected_revision: u64,
        request_id: impl Into<String>,
        definition: ComponentDefinition,
    ) -> crate::Result<AcceptanceReceipt> {
        self.management()?
            .create_component(expected_revision, request_id.into(), definition)
            .await
            .map_err(Into::into)
    }

    /// Returns whether this instance has initialized its configuration owner.
    ///
    /// Every built instance has one.
    pub fn has_managed_configuration(&self) -> bool {
        self.management.get().is_some()
    }

    /// Returns whether accepted configuration is kept in an external durable store.
    pub fn configuration_is_persistent(&self) -> bool {
        self.management.get().is_some_and(Management::persistent)
    }

    fn management(&self) -> crate::Result<&Management> {
        self.management.get().ok_or_else(|| {
            crate::DrasiError::invalid_state(
                "the instance is not initialized; its configuration cannot be managed yet",
            )
        })
    }

    /// Replaces the whole desired configuration with `desired`.
    ///
    /// `desired` is the whole state, host-owned components, stores and
    /// providers (4.7) included: those it holds are stored with their owners
    /// as given, and those it lacks are removed. The author's and the hosts'
    /// rules apply only to definitions and host changes.
    ///
    /// The configuration is stored before anything is constructed. The
    /// receipt means accepted, not ready: call
    /// [`reconcile_desired_state`](Self::reconcile_desired_state) to wait for a
    /// pass and inspect individual creation and activation failures.
    ///
    /// # Errors
    ///
    /// As for [`apply_configuration`](Self::apply_configuration); also when
    /// `desired` is not reconstructible or a resource resolver refuses the
    /// transition.
    pub async fn apply_desired_state(
        &self,
        expected_revision: u64,
        request_id: impl Into<String>,
        desired: DesiredInstance,
    ) -> crate::Result<AcceptanceReceipt> {
        self.management()?
            .apply(expected_revision, request_id.into(), desired)
            .await
            .map_err(Into::into)
    }

    /// Applies configuration operations by ID, with one-time directives by
    /// ID, without compiling anything (4.6): the operations change the
    /// committed configuration, which must be at `expected_revision`, into
    /// the configuration they describe. A child instance of an isolation
    /// group receives its share this way; the parent assigned every ID and
    /// name. The plan of an `updated` component operation is the parent's:
    /// a rebuild that another instance causes (7.3), applied as planned to
    /// a component built here that holds what it rebuilds.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is not at `expected_revision`,
    /// an operation does not match the configuration
    /// ([`apply_change`]), a directive names what the change does not do,
    /// or the request is refused as [`apply_configuration`](Self::apply_configuration)
    /// is.
    pub async fn apply_operations(
        &self,
        expected_revision: u64,
        request_id: impl Into<String>,
        operations: &[drasi_contracts::configuration_change::ConfigurationOperation],
        directives: Vec<drasi_contracts::configuration_change::ChangeDirective>,
    ) -> crate::Result<AcceptanceReceipt> {
        let management = self.management()?;
        let current = management.configuration()?;
        if current.revision != expected_revision {
            return Err(crate::DrasiError::from(anyhow::Error::from(
                ManagementError::RevisionConflict {
                    expected: expected_revision,
                    actual: current.revision,
                },
            )));
        }
        let desired = apply_change(&current.desired, operations)?;
        let plans = operations
            .iter()
            .filter_map(|operation| match operation {
                drasi_contracts::configuration_change::ConfigurationOperation::Updated {
                    after: drasi_contracts::configuration_change::ChangeRecord::Component(after),
                    plan: Some(plan),
                    ..
                } => Some((after.id.clone(), plan.clone())),
                _ => None,
            })
            .collect();
        management
            .apply_directed(
                expected_revision,
                request_id.into(),
                desired,
                directives,
                plans,
            )
            .await
            .map_err(Into::into)
    }

    /// Returns the committed desired configuration.
    ///
    /// Treat the result as privileged: definitions may contain literal
    /// credentials or secret references.
    ///
    /// # Errors
    ///
    /// Returns an error while the store cannot confirm an ambiguous commit;
    /// reconciliation reloads the authoritative state before applying it.
    pub fn desired_configuration(&self) -> crate::Result<CommittedConfiguration> {
        self.management()?.configuration().map_err(Into::into)
    }

    /// Exports the stored configuration as a graph definition in normal form
    /// (6.1).
    ///
    /// The export reads only the stored desired state, never the running
    /// graph. It writes each component by name with its `kind`, `version`
    /// and `config`, its inputs and each setting that differs from its
    /// default; every environment and parameter reference as written, never
    /// the value it last resolved to; and no secret, because the stored
    /// state holds only references. Seeding another instance from it
    /// creates the same components with that instance's own IDs, unless
    /// `options.exact` writes them too.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidState`] if the instance is not
    /// initialized or its configuration cannot be confirmed, and
    /// [`crate::DrasiError::InvalidConfig`] carrying
    /// [`crate::definition::ExportRefused`], which lists every item, when the
    /// stored state holds something only the low-level API can store: a
    /// custom resource entry, a resource with no recorded origin or an
    /// external pipe (6.2).
    pub async fn export_definition(
        &self,
        options: crate::definition::ExportOptions,
    ) -> crate::Result<crate::definition::GraphDefinition> {
        let management = self.management()?;
        let committed = management.configuration().map_err(|error| {
            crate::DrasiError::invalid_state("the configuration cannot be confirmed")
                .with_cause(error)
        })?;
        let (factories, context) = management.definition_context();
        let compile = crate::definition::CompileContext::new(&factories, &context.instance_id)
            .with_provider_registry(&context.providers);
        crate::definition::export(&committed.desired, &compile, options).map_err(|refused| {
            crate::DrasiError::invalid_config(refused.to_string()).with_cause(refused)
        })
    }

    /// What a definition writes for the component `id` (6.1), with the IDs
    /// the author wrote: its entry, or why a definition has none (an object
    /// the program supplied, a component outside the author's
    /// configuration). Refused, as an export is, for what its entry cannot
    /// say.
    pub(crate) fn export_component(
        &self,
        id: &ComponentId,
    ) -> crate::Result<crate::definition::ComponentExport> {
        let management = self.management()?;
        let committed = management.configuration()?;
        let (factories, context) = management.definition_context();
        let compile = crate::definition::CompileContext::new(&factories, &context.instance_id)
            .with_provider_registry(&context.providers);
        crate::definition::export_component(&committed.desired, &compile, id).map_err(|refused| {
            crate::DrasiError::invalid_config(refused.to_string()).with_cause(refused)
        })
    }

    /// The normal form of `definition` (3.13), with each omitted `version`
    /// filled from this instance's registered factories.
    ///
    /// Normalizing compiles the definition against the instance's
    /// factories, provider factories and the parameter values of this run,
    /// and changes nothing. It needs nothing the program supplies at a run:
    /// application components and a temporary directory.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidState`] if the instance is not
    /// initialized, and [`crate::DrasiError::InvalidConfig`] carrying the
    /// [`crate::definition::DefinitionError`] when the definition does not
    /// compile.
    pub fn normalize_definition(
        &self,
        definition: crate::definition::GraphDefinition,
    ) -> crate::Result<crate::definition::GraphDefinition> {
        let (factories, context) = self.management()?.definition_context();
        // A value is given only for a parameter the definition declares.
        let parameters: BTreeMap<String, serde_json::Value> = context
            .parameters
            .iter()
            .filter(|(name, _)| definition.parameters.contains_key(*name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let compile = crate::definition::CompileContext::new(&factories, &context.instance_id)
            .with_provider_registry(&context.providers)
            .with_parameters(&parameters)
            .with_host_owners(&context.host_owners);
        crate::definition::normalize(&definition, &compile).map_err(|error| {
            crate::DrasiError::invalid_config(format!("invalid graph definition: {error}"))
                .with_cause(error)
        })
    }

    /// The JSON Schema of a graph definition for this instance (8.3): the
    /// format's schema, with one `if kind / then config` branch for each
    /// registered component, store, secret store and identity provider kind
    /// whose `config` schema has its derived settings removed, its positions
    /// that name components typed as names, and its nested positions typed as
    /// steps or as a definition. Before the instance is initialized it is the
    /// format's schema alone.
    pub fn definition_schema(&self) -> serde_json::Value {
        match self.management() {
            Ok(management) => {
                let (factories, context) = management.definition_context();
                crate::definition::definition_schema(&factories, &context.providers)
            }
            Err(_) => drasi_contracts::definition::graph_definition_schema(),
        }
    }

    /// Returns the current management status: the accepted revision and how far
    /// the graph has applied it.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or its configuration
    /// owner has closed.
    pub async fn management_status(&self) -> crate::Result<ManagementStatus> {
        self.management()?.status().await.map_err(Into::into)
    }

    /// What the orphan pruning of the latest start found and did (spec 7.2):
    /// at each start, once the configuration is reconciled, a background task
    /// lists the owners of data in the persistent stores and of external
    /// state, and erases the data of owners the configuration no longer has.
    /// Start-up never waits for it.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized.
    pub fn pruning_status(&self) -> crate::Result<PruningStatus> {
        Ok(self.management()?.pruning().borrow().clone())
    }

    /// Follows [`Self::pruning_status`] as the background pruning advances.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized.
    pub fn pruning_updates(&self) -> crate::Result<tokio::sync::watch::Receiver<PruningStatus>> {
        Ok(self.management()?.pruning())
    }

    /// Runs a reconciliation pass towards the accepted configuration and
    /// returns the resulting status.
    ///
    /// Inspect [`ManagementStatus::converged`] and the components' own status
    /// for creation and activation failures; they are not errors of this call.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized, its configuration
    /// owner has closed, or the pass could not run.
    pub async fn reconcile_desired_state(&self) -> crate::Result<ManagementStatus> {
        self.management()?.reconcile().await.map_err(Into::into)
    }

    /// Registers a component factory for existing and later declarations.
    ///
    /// Declarations waiting for this factory kind resume; the factory is kept
    /// for later reconciliation.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or the factory
    /// conflicts with a registered one.
    pub async fn register_component_factory(
        &self,
        factory: Arc<dyn crate::graph::ComponentFactory>,
    ) -> crate::Result<()> {
        self.state_guard.require_initialized()?;
        if let Some(management) = self.management.get() {
            management.register(factory).await.map_err(Into::into)
        } else {
            self.graph_control()?
                .register_factory(factory)
                .await
                .map_err(|error| crate::DrasiError::Internal(error.into()))
        }
    }

    /// Returns the stored receipt of the request with this ID, if any.
    ///
    /// # Errors
    ///
    /// Returns an error if the ID is invalid or the store cannot be read.
    pub async fn configuration_receipt(
        &self,
        request_id: impl Into<String>,
    ) -> crate::Result<Option<AcceptanceReceipt>> {
        self.management()?
            .receipt(request_id.into())
            .await
            .map_err(Into::into)
    }

    /// The configuration changes accepted after revision `after_revision`,
    /// oldest first: one for each revision, each with the request that made
    /// it (8.2). A request that changed nothing and carried no directive
    /// kept its revision and made none.
    ///
    /// # Errors
    ///
    /// Returns an error carrying [`ManagementError::ChangesNotRetained`] when
    /// the configuration store no longer holds every change after that
    /// revision, or when the instance is not initialized or the store fails.
    pub async fn configuration_changes(
        &self,
        after_revision: u64,
    ) -> crate::Result<Vec<drasi_contracts::configuration_change::ConfigurationChange>> {
        self.management()?
            .configuration_changes(after_revision)
            .await
            .map_err(Into::into)
    }

    /// Returns a fresh request ID for a new configuration operation.
    ///
    /// Reuse the same ID for retries of that operation. A store with opt-in
    /// receipt expiry may expire older receipts here.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration store fails.
    pub async fn new_configuration_request_id(&self) -> crate::Result<String> {
        self.management()?
            .new_request_id()
            .await
            .map_err(Into::into)
    }

    /// Lists the summaries of stored configuration snapshots.
    ///
    /// Returns at most `limit` entries after the name `after`, in the store's
    /// order; `after` is the last name of the previous page, not a consistent
    /// view across calls.
    ///
    /// # Errors
    ///
    /// Returns an error if `after` is not a valid name or the store fails.
    pub async fn list_configuration_snapshots(
        &self,
        after: Option<String>,
        limit: std::num::NonZeroUsize,
    ) -> crate::Result<Vec<ConfigurationSnapshotSummary>> {
        self.management()?
            .list_snapshots(after, limit)
            .await
            .map_err(Into::into)
    }

    /// Deletes the stored configuration snapshot with this name.
    ///
    /// `expected_revision` is the revision of the snapshot itself (the
    /// revision that the configuration had when the snapshot was stored), as
    /// [`ConfigurationSnapshotSummary::revision`] gives it. It is not the
    /// current revision of the configuration.
    ///
    /// Returns whether a snapshot was deleted.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is invalid, the snapshot is not at
    /// `expected_revision`, or the store fails.
    pub async fn delete_configuration_snapshot(
        &self,
        name: impl Into<String>,
        expected_revision: u64,
    ) -> crate::Result<bool> {
        self.management()?
            .delete_snapshot(name.into(), expected_revision)
            .await
            .map_err(Into::into)
    }

    /// Stores the committed configuration as an immutable named snapshot and
    /// returns it.
    ///
    /// The snapshot includes components that have never constructed
    /// successfully. It does not capture runtime data. Treat it as privileged.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is invalid or taken, or the store fails.
    pub async fn snapshot_desired_configuration(
        &self,
        name: impl Into<String>,
    ) -> crate::Result<CommittedConfiguration> {
        self.management()?
            .snapshot(name.into())
            .await
            .map_err(Into::into)
    }

    /// Returns the stored configuration snapshot with this name, if any.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is invalid or the store fails.
    pub async fn load_configuration_snapshot(
        &self,
        name: impl Into<String>,
    ) -> crate::Result<Option<CommittedConfiguration>> {
        self.management()?
            .load_snapshot(name.into())
            .await
            .map_err(Into::into)
    }

    /// Accepts the stored configuration snapshot with this name as the desired
    /// configuration.
    ///
    /// Like [`apply_desired_state`](Self::apply_desired_state), the receipt
    /// means accepted, not ready, and the snapshot is the whole state: the
    /// host-owned components, stores and providers it holds (4.7) are
    /// restored with it, and those it lacks are removed.
    ///
    /// # Errors
    ///
    /// As for [`apply_desired_state`](Self::apply_desired_state); also when no
    /// snapshot has this name.
    pub async fn restore_configuration_snapshot(
        &self,
        name: impl Into<String>,
        expected_revision: u64,
        request_id: impl Into<String>,
    ) -> crate::Result<AcceptanceReceipt> {
        self.management()?
            .restore_snapshot(name.into(), expected_revision, request_id.into())
            .await
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_written_before_the_current_format_are_refused_by_version() {
        let mut record = serde_json::to_value(DesiredInstance::default()).unwrap();
        record["version"] = 2.into();
        record["plain"] = serde_json::json!([{
            "id": "00000000-0000-0000-0000-000000000001",
            "name": "orders",
            "autoStart": true,
            "component": {"type": "source", "kind": "postgres", "configuration": {}}
        }]);
        let error = serde_json::from_value::<DesiredInstance>(record.clone()).unwrap_err();
        assert!(
            error.to_string().starts_with(
                "unsupported desired instance version 2; this release reads version 3"
            ),
            "{error}"
        );
        let committed = serde_json::json!({
            "revision": 4,
            "desired": record,
            "pending_updates": []
        });
        let error = serde_json::from_value::<CommittedConfiguration>(committed).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported desired instance version 2"),
            "{error}"
        );
        record.as_object_mut().unwrap().remove("version");
        let error = serde_json::from_value::<DesiredInstance>(record).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("unsupported desired instance version (missing)"),
            "{error}"
        );

        let current = DesiredInstance::default();
        assert_eq!(current.version, DESIRED_INSTANCE_VERSION);
        assert_eq!(
            serde_json::from_value::<DesiredInstance>(serde_json::to_value(&current).unwrap())
                .unwrap(),
            current
        );
        let mut unknown = serde_json::to_value(&current).unwrap();
        unknown["plain"] = serde_json::json!([]);
        assert!(serde_json::from_value::<DesiredInstance>(unknown)
            .unwrap_err()
            .to_string()
            .contains("unknown field"));
    }

    fn component(name: &str) -> crate::graph::DesiredComponent {
        let id = ComponentId::generate();
        crate::graph::ComponentAddition::declaration(
            ComponentName::try_new(name).unwrap(),
            crate::graph::ComponentSpecification {
                descriptor: crate::graph::ComponentDescriptor::try_new(id, Vec::new()).unwrap(),
                role: crate::graph::ComponentRole::Service,
                completion: None,
                implementation: crate::graph::ImplementationIdentity::try_new(
                    "test.service/service",
                    "1",
                )
                .unwrap(),
                configuration_version: 1,
                configuration: BTreeMap::new(),
                dependencies: BTreeMap::new(),
            },
        )
        .definition
    }

    /// Every authored fact of 5.2 that has a new home.
    fn authored() -> DesiredInstance {
        use drasi_contracts::definition::{
            Delivery, Publication, StateStoreDefault, TelemetryEntry, TelemetryProfileName,
        };
        let environment = ResourceId::try_new("environment").unwrap();
        let store = ResourceId::try_new("main-indexes").unwrap();
        let served = component("orders");
        let scheduled = component("orders-scheduled");
        let mut desired = DesiredInstance::default();
        desired.configuration.components = BTreeMap::from([
            (
                served.descriptor.id().clone(),
                ComponentRecord {
                    description: Some("Late orders.".into()),
                    bindings: ComponentBindings {
                        state_store: Some("main".into()),
                        identity: Some(IdentityBinding::None),
                        delivery: Some(Delivery {
                            max_streams: 4.into(),
                            receipts_per_stream: 16.into(),
                        }),
                        publication: Some(Publication::NonAtomic),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
            (
                scheduled.descriptor.id().clone(),
                ComponentRecord {
                    origin: Some(GeneratedFor {
                        component: served.descriptor.id().clone(),
                        field: "scheduling".into(),
                    }),
                    ..Default::default()
                },
            ),
        ]);
        desired.topology.components = vec![served, scheduled];
        desired.topology.resources.push(ResourceSpecification {
            id: store.clone(),
            purpose: crate::graph::ResourcePurpose::StateStore,
            ownership: crate::graph::ResourceOwnership::Graph,
            binding: "main".into(),
        });
        desired.topology.resource_configurations.insert(
            store.clone(),
            ResourceEntry::custom("test.lib/indexes", serde_json::json!({})).unwrap(),
        );
        desired.configuration.resource_origins.insert(
            store,
            ResourceOrigin::Provider {
                role: ResourceRole::StateStore,
                name: "main".into(),
            },
        );
        desired.providers = vec![
            DesiredProvider {
                name: "db-login".into(),
                role: ResourceRole::IdentityProvider,
                kind: "drasi.identity-provider/test".into(),
                version: None,
                description: None,
                temporary: None,
                context: BTreeMap::from([("tenant".into(), "shop".into())]),
                config: Some(BTreeMap::new()),
                owner: None,
            },
            DesiredProvider {
                name: "main".into(),
                role: ResourceRole::StateStore,
                kind: "drasi.state-store/rocksdb".into(),
                version: Some("1.2.0".into()),
                description: Some("Durable indexes.".into()),
                temporary: Some(false),
                context: BTreeMap::new(),
                owner: None,
                config: Some(BTreeMap::from([(
                    Arc::from("path"),
                    ConfigurationValue::Reference {
                        resource: environment,
                        key: "env:DATA_PATH".into(),
                        secret: false,
                    },
                )])),
            },
        ];
        desired.defaults = Some(Defaults {
            state_store: Some(StateStoreDefault::All("main".into())),
            identity: Some("db-login".into()),
            ..Default::default()
        });
        desired.instance = Some(InstanceSettings {
            id: Some("drasi-lib".into()),
            telemetry: Some(TelemetryEntry {
                profile: Some(TelemetryProfileName::Basic.into()),
                ..Default::default()
            }),
            ..Default::default()
        });
        desired
    }

    #[test]
    fn authored_homes_round_trip_and_stay_unresolved() {
        let desired = authored().normalized().unwrap();
        let record = serde_json::to_value(&desired).unwrap();
        assert_eq!(
            record["providers"][0]["config"]["path"],
            serde_json::json!({"Reference": {
                "resource": "environment", "key": "env:DATA_PATH", "secret": false
            }})
        );
        let scheduled = record["topology"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|component| component["name"] == "orders-scheduled")
            .unwrap();
        assert_eq!(
            record["configuration"]["components"][scheduled["descriptor"]["id"].as_str().unwrap()]
                ["origin"]["field"],
            "scheduling"
        );
        assert!(record["topology"].get("resource_origins").is_none());
        assert_eq!(
            serde_json::from_value::<DesiredInstance>(record).unwrap(),
            desired
        );
        let graph = desired
            .topology
            .build(crate::graph::TopologyBindings::default())
            .unwrap();
        let mut published = graph
            .snapshot()
            .select(crate::graph::GraphSelection::All)
            .unwrap();
        let mut stored = desired.topology.clone();
        for topology in [&mut published, &mut stored] {
            topology
                .components
                .sort_by(|left, right| left.descriptor.id().cmp(right.descriptor.id()));
        }
        assert_eq!(published.components, stored.components);

        let mut duplicate = authored();
        duplicate.providers.push(duplicate.providers[1].clone());
        assert!(duplicate
            .normalized()
            .unwrap_err()
            .to_string()
            .contains("stateStores declares 'main' more than once"));
        let mut shared = authored();
        let mut vault = shared.providers[1].clone();
        vault.role = ResourceRole::SecretStore;
        shared.providers.push(vault);
        assert!(shared
            .normalized()
            .unwrap_err()
            .to_string()
            .contains("'main' is declared in both stateStores and secretStores"));
    }

    #[test]
    fn the_configuration_record_names_only_declared_components_and_resources() {
        let mut desired = authored();
        let component = desired.topology.components[0].descriptor.id().clone();
        desired.configuration.resource_origins.insert(
            ResourceId::try_new("missing").unwrap(),
            ResourceOrigin::Slot {
                component,
                slot: "processing".into(),
            },
        );
        assert!(desired
            .normalized()
            .unwrap_err()
            .to_string()
            .contains("resource origin names undeclared resource missing"));

        let mut desired = authored();
        let removed = desired.topology.components.remove(0);
        assert!(desired
            .clone()
            .normalized()
            .unwrap_err()
            .to_string()
            .contains(&format!(
                "configuration record names undeclared component {}",
                removed.descriptor.id()
            )));
        desired.configuration.retain_known(&desired.topology);
        assert!(!desired
            .configuration
            .components
            .contains_key(removed.descriptor.id()));
        desired.normalized().unwrap();
    }
}
