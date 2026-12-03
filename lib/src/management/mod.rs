// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Instance configuration management. Every instance has a configuration store;
//! the default is private in-memory storage. Factories, resource resolution and
//! durable storage are supplied by the embedding host; plugin loading remains external.

mod store;
pub use store::{
    AcceptanceReceipt, AcceptedComponentCreation, AcceptedComponentIdentity,
    CommittedConfiguration, ComponentIdAllocation, ConfigurationSession,
    ConfigurationSnapshotSummary, ConfigurationStore, ConfigurationStoreGuarantees,
    ManagementError,
};
mod authoring;
mod memory;
pub use authoring::{ConfigurationRequest, NewComponentDefinition};
mod transitions;
pub use transitions::{
    validate_recovery_resource_changes, RecoveryRetirementAuthorization, RecoveryTransitionRequired,
};
mod runtime;
pub(crate) use runtime::{AuthoringOperation, Management};
mod declarations;
mod queries;
mod updates;
pub use queries::{QueryDefinition, QueryRecord};
pub use updates::{AcceptedComponentUpdate, ComponentUpdateCompletion, ComponentUpdateDefinition};

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
pub(crate) use runtime::{compose_definition, equivalent};
use serde::{Deserialize, Deserializer, Serialize};

use crate::graph::{
    ComponentId, ComponentName, DesiredTopology, FactoryRegistry, ImplementationIdentity,
    LifecyclePolicy, PortId, ResourceHandle, ResourceId, ResourceSpecification, StreamId,
};

/// Reconstructible authoring input. Identity assignment occurs inside management
/// and commits with the existing request receipt before any factory executes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentDefinition {
    pub name: ComponentName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ComponentId>,
    pub implementation: ImplementationIdentity,
    pub configuration: serde_json::Value,
    #[serde(default)]
    pub dependencies: BTreeMap<Arc<str>, Vec<ResourceId>>,
    #[serde(default)]
    pub streams: BTreeMap<PortId, StreamId>,
    #[serde(default)]
    pub lifecycle: LifecyclePolicy,
}

/// The stored format of [`DesiredInstance`] this release reads and writes.
///
/// Version 3 removed the legacy source and reaction records. Configuration
/// written in an earlier format is refused, not migrated.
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

/// Declaratively managed components in a DrasiLib instance. Generated query
/// infrastructure and instance-provided services are not reconstruction recipes.
///
/// Decoding checks [`DESIRED_INSTANCE_VERSION`] before any other field, so a
/// record in another format fails with [`UnsupportedDesiredInstanceVersion`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DesiredInstance {
    pub version: u32,
    pub topology: DesiredTopology,
    /// Query recipes, including pending and failed declarations. The registered
    /// query factory compiles them; they are not snapshots of constructed queries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<QueryRecord>,
    /// A revision-bound, persisted authorization to abandon a removed domain's
    /// pending obligations. This neither deletes nor resets its stored data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement: Option<RecoveryRetirementAuthorization>,
}

impl<'de> Deserialize<'de> for DesiredInstance {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        const FIELDS: &[&str] = &["version", "topology", "queries", "retirement"];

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
                let mut queries = None;
                let mut retirement = None;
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
                        "queries" if queries.is_none() => queries = Some(map.next_value()?),
                        "retirement" if retirement.is_none() => {
                            retirement = Some(map.next_value()?)
                        }
                        "topology" | "queries" | "retirement" => {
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
                    queries: queries.unwrap_or_default(),
                    retirement: retirement.unwrap_or_default(),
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
            retirement: None,
            queries: Vec::new(),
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
            retirement: None,
            queries: Vec::new(),
        }
    }
}

impl DesiredInstance {
    /// Validate reconstructibility and canonicalize declaration ordering without
    /// invoking factories or providers. Hosts seeding a configuration store must
    /// use the same form as ordinary desired-state acceptance.
    pub fn normalized(self) -> crate::error::Result<Self> {
        runtime::normalize(self).map_err(crate::DrasiError::invalid_config_cause)
    }
}

/// Resolve a persisted provider recipe. Implementations retain loading, secret
/// and backend-specific policy outside drasi-lib. Successful resources transfer
/// the declared cleanup ownership to the graph. Replacements are constructed
/// only after the graph releases the prior owner. Resolution is cancellation-safe
/// and bounded by the instance's resource-construction deadline (30 seconds by
/// default); partial acquisitions must be
/// released if the resolver fails or its future is dropped.
#[async_trait]
pub trait ManagementResourceResolver: Send + Sync {
    /// Assess an explicit provider recipe change that replaces live users.
    ///
    /// This is the provider owner's pure configuration assessment, not permission
    /// from its consumers. Both topologies include the provider's prerequisites.
    /// Currently only `Recreate` with `Preserve` is supported: reconciliation
    /// retires old users and ownership before constructing the accepted target.
    /// Borrowed providers cannot be updated through this contract. The separate
    /// `validate_transition` recovery-domain policy still applies.
    fn plan_update(
        &self,
        resource: &ResourceId,
        _previous: &DesiredTopology,
        _desired: &DesiredTopology,
    ) -> anyhow::Result<crate::graph::ComponentUpdatePlan> {
        anyhow::bail!("resource {resource} owner does not support live recipe updates")
    }

    /// Pure pre-acceptance validation, including when old resources could not be
    /// reconstructed. Resolvers offering persistent processing services must
    /// protect their recovery domains; wrappers must forward this policy.
    /// Never assume that a missing live handle means storage is empty.
    fn validate_transition(
        &self,
        _previous: &DesiredTopology,
        _desired: &DesiredTopology,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resolve(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<ResourceHandle>;

    async fn resolve_with_dependencies(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        configuration: &serde_json::Value,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        anyhow::ensure!(
            dependencies.is_empty(),
            "resource resolver does not support dependencies"
        );
        self.resolve(instance_id, graph_id, specification, configuration)
            .await
    }
}

/// Bind a recipe without acquiring its storage. The graph constructs it after
/// dependencies exist and previous owners have completed cleanup.
pub fn resource_constructor(
    resolver: Arc<dyn ManagementResourceResolver>,
    instance_id: impl Into<String>,
    graph_id: impl Into<String>,
    specification: ResourceSpecification,
    configuration: serde_json::Value,
) -> Arc<dyn crate::graph::ResourceConstructor> {
    Arc::new(runtime::ManagedResource {
        resolver,
        instance_id: instance_id.into(),
        graph_id: graph_id.into(),
        specification,
        configuration,
    })
}

#[derive(Default)]
pub struct NoManagementResources;

#[async_trait]
impl ManagementResourceResolver for NoManagementResources {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &serde_json::Value,
    ) -> anyhow::Result<ResourceHandle> {
        anyhow::bail!("no resolver supplied for resource {}", specification.id)
    }
}

/// Construction and persistence services. An omitted backend selects the
/// instance's private memory store; it does not disable configuration ownership.
pub(crate) struct ManagementOptions {
    pub(crate) factories: FactoryRegistry,
    pub(crate) resources: Arc<dyn ManagementResourceResolver>,
    pub(crate) store: Option<Arc<dyn ConfigurationStore>>,
}

impl Default for ManagementOptions {
    fn default() -> Self {
        Self {
            factories: FactoryRegistry::standard(),
            resources: Arc::new(NoManagementResources),
            store: None,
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
    /// Erase the component's stored state (state-store partition, checkpoints,
    /// recovery metadata) and let its plugin release external resources.
    /// Queries always erase their state.
    pub erase_data: bool,
}

impl crate::DrasiLib {
    /// Remove a source, query or reaction by UUID through the configuration owner
    /// and wait until it has stopped and, when requested, its data is erased.
    ///
    /// Components that other components depend on are rejected. Retries with the
    /// same [`ComponentRemoval::request_id`] are safe after success or failure.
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

    /// Accept updates and new ID-omitting definitions through one atomic request.
    /// A matching retry returns all original assignments without recreating members.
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

    /// Build and accept a complete recipe batch with scoped UUID allocation.
    /// This callback prepares definitions only: component/resource constructors run
    /// after acceptance. Retries replay the stored allocator transcript.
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

    /// Assign and accept a query recipe before construction. Retry the same
    /// request ID and original input to recover its original UUID/receipt.
    pub async fn create_managed_query(
        &self,
        expected_revision: u64,
        request_id: impl Into<String>,
        definition: QueryDefinition,
    ) -> crate::Result<AcceptanceReceipt> {
        self.management()?
            .create_query(expected_revision, request_id.into(), definition)
            .await
            .map_err(Into::into)
    }

    /// Allocate and durably accept one reconstructible component. Reusing the
    /// request ID and identical input returns the same assigned UUID even after
    /// deletion; it never readmits the removed object.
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

    /// Whether this instance has initialized its configuration owner.
    pub fn has_managed_configuration(&self) -> bool {
        self.management.get().is_some()
    }

    /// Whether accepted configuration is backed by an external durable store.
    pub fn configuration_is_persistent(&self) -> bool {
        self.management.get().is_some_and(Management::persistent)
    }

    fn management(&self) -> crate::Result<&Management> {
        self.management.get().ok_or_else(|| crate::DrasiError::invalid_state(
                "management is not configured; build the instance with a component factory registry",
            ))
    }

    /// Durably accept managed component definitions before construction. The
    /// receipt means accepted, not ready. Call reconcile_desired_state to wait
    /// for a pass and inspect individual creation/activation failures.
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

    /// Privileged: definitions may contain literal credentials or secret refs.
    /// Returns an error while an ambiguous commit cannot be confirmed by the
    /// store; reconciliation reloads authoritative state before applying it.
    pub fn desired_configuration(&self) -> crate::Result<CommittedConfiguration> {
        self.management()?.configuration().map_err(Into::into)
    }

    pub async fn management_status(&self) -> crate::Result<ManagementStatus> {
        self.management()?.status().await.map_err(Into::into)
    }

    pub async fn reconcile_desired_state(&self) -> crate::Result<ManagementStatus> {
        self.management()?.reconcile().await.map_err(Into::into)
    }

    /// Supply a factory to existing declarations and retain it for reconciliation.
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

    pub async fn configuration_receipt(
        &self,
        request_id: impl Into<String>,
    ) -> crate::Result<Option<AcceptanceReceipt>> {
        self.management()?
            .receipt(request_id.into())
            .await
            .map_err(Into::into)
    }

    /// Generate an ID for a new configuration operation. Reuse the same ID for
    /// retries. Opt-in expiry stores may expire a full previous batch here.
    pub async fn new_configuration_request_id(&self) -> crate::Result<String> {
        self.management()?
            .new_request_id()
            .await
            .map_err(Into::into)
    }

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

    /// Privileged, immutable committed configuration snapshot, including nodes
    /// that have never constructed successfully. Does not snapshot runtime data.
    pub async fn snapshot_desired_configuration(
        &self,
        name: impl Into<String>,
    ) -> crate::Result<CommittedConfiguration> {
        self.management()?
            .snapshot(name.into())
            .await
            .map_err(Into::into)
    }

    pub async fn load_configuration_snapshot(
        &self,
        name: impl Into<String>,
    ) -> crate::Result<Option<CommittedConfiguration>> {
        self.management()?
            .load_snapshot(name.into())
            .await
            .map_err(Into::into)
    }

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
}
