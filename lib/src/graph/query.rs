// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! `QueryConfig` query authoring around a selected query execution factory.

pub(in crate::graph) mod api;
pub(in crate::graph) mod bootstrap;
pub(in crate::graph) mod configuration;
pub(in crate::graph) mod construction;
#[cfg(test)]
pub(in crate::graph) mod fixture;
pub(in crate::graph) mod pipeline;
pub(in crate::graph) mod scheduling;

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc};

use async_trait::async_trait;
use drasi_core::graph::StateStore;
pub use drasi_query_common::ContinuousQueryDefinition;
use drasi_query_common::{parser, QueryExecutionSettingsExt};

pub use drasi_query_common::query_state::{
    QueryHistoryError, QueryRecoveryView, QueryResultSnapshot, QueryResults,
};

use super::{
    ComponentCreationError, ComponentDescriptor, ComponentFactory, ComponentId, ComponentRole,
    ComponentSpecification, ConfigurationField, ConfigurationSchema, ConfigurationType,
    ConfigurationValue, ConstructedComponent, ConstructionContext, FactoryDescriptor,
    ImplementationIdentity, QueryBootstrapResource, QueryOptions, QueryPublicationMode,
    QueryRecoveryPolicy, ResourcePurpose, ResourceRequirement, StreamId,
};
use super::{QueryExecutionSettings, QueryMiddlewareResource};
use super::{QuerySourceProgressResource, SourceProgressKey};

pub use drasi_contracts::GraphQueryLanguage;

#[cfg(test)]
mod tests;

pub(crate) fn progress_key(
    stream: &StreamId,
    source: Option<&ComponentId>,
) -> drasi_core::interface::CheckpointKey {
    match source {
        Some(source) => drasi_core::interface::CheckpointKey::Source(source.clone()),
        None => drasi_core::interface::CheckpointKey::Stream(stream.clone()),
    }
}

pub(crate) fn progress_identity(
    key: &drasi_core::interface::CheckpointKey,
) -> anyhow::Result<SourceProgressKey> {
    match key {
        drasi_core::interface::CheckpointKey::Source(source) => {
            Ok(SourceProgressKey::Source(source.clone()))
        }
        drasi_core::interface::CheckpointKey::Stream(stream) => {
            Ok(SourceProgressKey::Stream(stream.clone()))
        }
        drasi_core::interface::CheckpointKey::Path { producer, streams } => {
            Ok(SourceProgressKey::Path {
                producer: producer.clone(),
                streams: streams.clone(),
            })
        }
        _ => anyhow::bail!("metadata is not an input progress checkpoint"),
    }
}

pub struct QueryStateStoreResource(pub Arc<dyn StateStore>);

/// What a state store provides, for the resource handle that binds it
/// ([`drasi_contracts::state_store_claims`]): its two storage services,
/// `indexedState` and `keyValueState`, and `persistence` exactly when it
/// guarantees that committed data survives a process restart.
pub fn state_store_claims(provider: &dyn StateStore) -> Vec<drasi_contracts::Claim> {
    drasi_contracts::state_store_claims(provider.durability())
}

impl QueryStateStoreResource {
    /// A resource handle binding `provider`, declaring what it provides.
    pub fn handle(
        purpose: super::ResourcePurpose,
        provider: Arc<dyn StateStore>,
    ) -> super::ResourceHandle {
        let claims = state_store_claims(provider.as_ref());
        super::ResourceHandle::new(purpose, Arc::new(Self(provider))).with_claims(claims)
    }
}

/// The declaration of a query whose state and outputs follow what its state
/// store provides, the same claims as the query plugin's own form
/// (`drasi_plugin_sdk::continuous_model::declare`): its output always gives a new
/// subscriber its current results (`startingState`); on a store with
/// `persistence`, it provides `persistence` and its outputs a durable
/// identity with `replay` (and `atomicCommit` under `atomic` publication),
/// and it requires `restartableOutput` of each producer it reads and
/// `stableComponentIds`; on another, its outputs a volatile identity; with
/// no store known, no storage. A bound `indexes` slot requires
/// `indexedState`, including a store supplied with a process-local batch.
/// A query reads durable or quiescent initialization on
/// its bootstrap input and serves its committed output snapshot on its
/// bootstrap output.
pub(super) fn indexed_declaration(
    descriptor: &ComponentDescriptor,
    persistence: Option<bool>,
    atomic: bool,
) -> drasi_contracts::InstanceDeclaration {
    use drasi_contracts::{Capability, Claim, IdentityGrade, InstanceDeclaration};
    let declaration = InstanceDeclaration::new(
        drasi_contracts::ComponentDescription::undeclared().with_bootstrap_ports(
            descriptor,
            drasi_contracts::BootstrapInputDescription::DURABLE,
            drasi_contracts::BootstrapOutputDescription::OUTPUT_SNAPSHOT,
        ),
    )
    .providing_on_outputs(descriptor, Capability::StartingState);
    let declaration = if persistence.is_some() {
        declaration.requiring(Claim::slot(Capability::IndexedState, "indexes"))
    } else {
        declaration
    };
    match persistence {
        Some(true) => {
            let declaration = declaration
                .providing(Claim::component(Capability::Persistence))
                .providing_on_outputs(
                    descriptor,
                    Capability::OutputIdentity(IdentityGrade::Durable),
                )
                .providing_on_outputs(descriptor, Capability::Replay)
                .requiring_on_inputs(descriptor, Capability::RestartableOutput)
                .requiring(Claim::component(Capability::StableComponentIds));
            if atomic {
                declaration.providing_on_outputs(descriptor, Capability::AtomicCommit)
            } else {
                declaration
            }
        }
        Some(false) => declaration.providing_on_outputs(
            descriptor,
            Capability::OutputIdentity(IdentityGrade::Volatile),
        ),
        None => declaration,
    }
}

/// The kind lists of a query declared by [`indexed_declaration`]: the query
/// plugin's lists (`drasi_plugin_sdk::continuous_model::kind_capabilities`), so
/// one kind publishes one set of lists for both of its forms. The plugin's
/// own form requires `indexedState` of its `processing` slot, which the Host
/// adds to its declaration.
pub(super) fn indexed_kind_capabilities() -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim, IdentityGrade, KindCapabilities, PortId};
    KindCapabilities::new()
        .with_provides(Claim::output(Capability::StartingState, PortId::output()))
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_may_provide(Claim::any_output(Capability::OutputIdentity(
            IdentityGrade::Durable,
        )))
        .with_may_provide(Claim::any_output(Capability::Replay))
        .with_may_provide(Claim::any_output(Capability::AtomicCommit))
        .with_may_require(Claim::slot(Capability::Persistence, "processing"))
        .with_may_require(Claim::slot(Capability::IndexedState, "processing"))
        .with_may_require(Claim::slot(Capability::IndexedState, "indexes"))
        .with_may_require(Claim::any_input(Capability::RestartableOutput))
        .with_may_require(Claim::component(Capability::StableComponentIds))
}

/// A query's declaration: [`indexed_declaration`] for its bound index
/// store and its publication. A bound `bootstrap` resource is the query's
/// component-wide seed, so its connected inputs carry only the live suffix.
pub(crate) fn query_declaration(
    specification: &super::ComponentSpecification,
    configuration: &BTreeMap<Arc<str>, serde_json::Value>,
    bound: &drasi_contracts::BoundClaims,
) -> drasi_contracts::InstanceDeclaration {
    let atomic = !matches!(
        specification.configuration.get("publication"),
        Some(ConfigurationValue::Literal(serde_json::Value::String(publication)))
            if publication == "nonAtomic"
    );
    let mut declaration = indexed_declaration(
        &specification.descriptor,
        bound_persistence(bound, "indexes"),
        atomic,
    );
    declaration.relations.local_seed = specification
        .dependencies
        .get("bootstrap")
        .is_some_and(|resources| !resources.is_empty());
    declaration.relations.bootstrap_labels = declared_labels(configuration);
    declaration
}

/// The labels a declared query reads, from its configuration as resolved
/// now ([`configuration::bootstrap_labels`]); none, which asks for
/// everything, when the query cannot bound them or its text or execution
/// settings cannot be read (the query then fails when it is built).
fn declared_labels(
    configuration: &BTreeMap<Arc<str>, serde_json::Value>,
) -> Option<drasi_contracts::BootstrapLabels> {
    let query = configuration.get("query")?.as_str()?;
    let language = language(configuration.get("language")).ok()?;
    let execution =
        drasi_query_common::query_execution_settings(|name| configuration.get(name)).ok()?;
    configuration::bootstrap_labels(&execution, query, language)
        .ok()
        .flatten()
}

/// Whether the resources bound to `slot` provide `persistence`; `None` when
/// nothing is bound to it.
pub(super) fn bound_persistence(bound: &drasi_contracts::BoundClaims, slot: &str) -> Option<bool> {
    bound.get(slot).map(|claims| {
        claims
            .iter()
            .any(|claim| claim.capability == drasi_contracts::Capability::Persistence)
    })
}

/// `QueryConfig` authoring and resource validation around a query plugin's
/// execution factory (its `QueryConstructor`).
pub struct ContinuousQueryFactory {
    descriptor: FactoryDescriptor,
    constructor: Arc<dyn super::QueryConstructor>,
}

fn factory_descriptor(implementation: ImplementationIdentity) -> FactoryDescriptor {
    {
        let fields = [
            ("query", ConfigurationType::String, true),
            ("stream", ConfigurationType::String, true),
            ("language", ConfigurationType::String, false),
            ("outboxCapacity", ConfigurationType::Integer, false),
            ("recovery", ConfigurationType::String, false),
            ("publication", ConfigurationType::String, false),
            ("resetConfiguration", ConfigurationType::Boolean, false),
            ("joins", ConfigurationType::Array, false),
            ("middleware", ConfigurationType::Array, false),
            ("inputs", ConfigurationType::Array, false),
            ("result", ConfigurationType::Object, false),
            ("sourceTransactions", ConfigurationType::Object, false),
            (
                construction::QUERY_DECLARATION_FIELD,
                ConfigurationType::Object,
                false,
            ),
        ]
        .into_iter()
        .map(|(name, value_type, required)| {
            (
                Arc::from(name),
                ConfigurationField {
                    constraint: match name {
                        "inputs" => Some(drasi_contracts::ConfigurationConstraint::query_inputs()),
                        construction::QUERY_DECLARATION_FIELD => Some(
                            drasi_contracts::ConfigurationConstraint::assigned_query_identity(),
                        ),
                        _ => None,
                    },
                    value_type,
                    required,
                    secret: false,
                },
            )
        })
        .collect();
        {
            FactoryDescriptor {
                implementation,
                role: ComponentRole::ContinuousModel,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields,
                    allow_additional: false,
                },
                dependencies: BTreeMap::from([
                    (
                        Arc::from("declaration"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<
                                crate::graph::query::configuration::QueryDeclaration,
                            >(ResourcePurpose::Component)
                        },
                    ),
                    (
                        Arc::from("backend"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QueryStateStoreResource>(
                                ResourcePurpose::StateStore,
                            )
                        },
                    ),
                    (
                        Arc::from("scheduling"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<super::QuerySchedulingResource>(
                                ResourcePurpose::FutureQueue,
                            )
                        },
                    ),
                    (
                        Arc::from("middleware"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QueryMiddlewareResource>(
                                ResourcePurpose::Middleware,
                            )
                        },
                    ),
                    (
                        Arc::from("indexes"),
                        ResourceRequirement {
                            // Failed declarations can precede index resolution.
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QueryStateStoreResource>(
                                ResourcePurpose::StateStore,
                            )
                        },
                    ),
                    (
                        Arc::from("bootstrap"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QueryBootstrapResource>(
                                ResourcePurpose::Bootstrap,
                            )
                        },
                    ),
                    (
                        Arc::from("source_progress"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QuerySourceProgressResource>(
                                ResourcePurpose::Checkpoint,
                            )
                        },
                    ),
                ]),
            }
        }
    }
}

pub(super) fn language(value: Option<&serde_json::Value>) -> anyhow::Result<GraphQueryLanguage> {
    match value
        .and_then(serde_json::Value::as_str)
        .unwrap_or("cypher")
    {
        "cypher" => Ok(GraphQueryLanguage::Cypher),
        "gql" => Ok(GraphQueryLanguage::Gql),
        _ => anyhow::bail!("unsupported query language"),
    }
}

pub(super) fn options(
    config: &BTreeMap<Arc<str>, serde_json::Value>,
) -> anyhow::Result<QueryOptions> {
    let recovery = match config
        .get("recovery")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("strict")
    {
        "strict" => QueryRecoveryPolicy::Strict,
        "autoReset" => QueryRecoveryPolicy::AutoReset,
        _ => anyhow::bail!("unsupported query recovery policy"),
    };
    let publication = match config
        .get("publication")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("atomic")
    {
        "atomic" => QueryPublicationMode::Atomic,
        "nonAtomic" => QueryPublicationMode::NonAtomic,
        _ => anyhow::bail!("unsupported query publication mode"),
    };
    Ok(QueryOptions {
        recovery,
        publication,
    })
}

impl ContinuousQueryFactory {
    /// Reuse query authoring and resource validation with a selected execution factory.
    pub fn with_constructor(
        implementation: ImplementationIdentity,
        constructor: Arc<dyn super::QueryConstructor>,
    ) -> Self {
        Self {
            descriptor: factory_descriptor(implementation),
            constructor,
        }
    }

    pub(crate) fn query_configuration(
        spec: &ComponentSpecification,
        graph_id: &str,
    ) -> anyhow::Result<crate::config::ResolvedQueryConfig> {
        let mut values = BTreeMap::new();
        for (name, value) in &spec.configuration {
            if let ConfigurationValue::Literal(value) = value {
                values.insert(name.clone(), value.clone());
            }
        }
        let text = values
            .get("query")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!("query text is unavailable before configuration resolution")
            })?;
        let stream = values
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "query output stream is unavailable before configuration resolution"
                )
            })?;
        let outbox = match values.get("outboxCapacity") {
            Some(value) => value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .and_then(NonZeroUsize::new)
                .ok_or_else(|| anyhow::anyhow!("invalid query output retention capacity"))?,
            None => const { NonZeroUsize::new(1000).expect("default capacity") },
        };
        let execution = drasi_query_common::query_execution_settings(|name| values.get(name))?;
        let definition = ContinuousQueryDefinition {
            graph_id: graph_id.into(),
            id: spec.descriptor.id().clone(),
            query: text.into(),
            language: language(values.get("language"))?,
            output_stream: StreamId::try_new(stream)?,
            outbox_capacity: outbox,
        };
        crate::graph::query::configuration::query_configuration(
            &execution,
            &definition,
            spec.dependencies.contains_key("bootstrap"),
            options(&values)?.recovery,
        )
    }
}

impl super::QueryAuthoring for ContinuousQueryFactory {
    fn query_descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        self.constructor.query_descriptor(id)
    }

    fn query_specification(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let mut configuration: BTreeMap<Arc<str>, serde_json::Value> =
            serde_json::from_value(super::literal_configuration(configuration)?)?;
        configuration
            .entry(Arc::from("stream"))
            .or_insert_with(|| serde_json::json!(format!("{id}/out")));
        drasi_query_common::query_execution_settings(|name| configuration.get(name))?;
        Ok(ComponentSpecification {
            descriptor: super::QueryAuthoring::query_descriptor(self, id)?,
            role: self.descriptor.role,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration: configuration
                .into_iter()
                .map(|(key, value)| (key, ConfigurationValue::Literal(value)))
                .collect(),
            dependencies: BTreeMap::new(),
        })
    }

    fn query_configuration(
        &self,
        spec: &ComponentSpecification,
        graph_id: &str,
    ) -> anyhow::Result<crate::config::ResolvedQueryConfig> {
        Self::query_configuration(spec, graph_id)
    }

    fn validate_execution(
        &self,
        execution: &QueryExecutionSettings,
        middleware: Option<&drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> anyhow::Result<()> {
        self.constructor.validate_execution(execution, middleware)
    }
}

#[async_trait]
impl ComponentFactory for ContinuousQueryFactory {
    /// Outputs follow what the bound state store provides.
    ///
    /// The query commits its source checkpoints in that provider, so a bound
    /// `source_progress` resource that provides `persistence` over a state
    /// store that does not is a false declaration and the query refuses
    /// it. A resource that claims nothing is accepted with any provider: a
    /// volatile resource and one that declares nothing claim the same.
    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        let indexes = bound_persistence(request.bound, "indexes");
        let progress = bound_persistence(request.bound, "source_progress");
        anyhow::ensure!(
            !(progress == Some(true) && indexes == Some(false)),
            "the query's source_progress resource provides `persistence` but its state \
             store does not; the query stores its checkpoints in that store",
        );
        let mut declaration =
            query_declaration(request.specification, request.configuration, request.bound);
        declaration.fingerprints = self.constructor.fingerprints(request);
        Ok(declaration)
    }
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        indexed_kind_capabilities()
    }
    fn supports_state_reconstruction(&self) -> bool {
        self.constructor.supports_state_reconstruction()
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn query_authoring(&self) -> Option<&dyn super::QueryAuthoring> {
        Some(self)
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        super::QueryAuthoring::query_specification(self, id, configuration)
    }
    fn validate_scope(
        &self,
        graph_id: &str,
        spec: &ComponentSpecification,
        declarations: &BTreeMap<super::ResourceId, super::ResourceSpecification>,
        resources: &BTreeMap<super::ResourceId, super::ResourceHandle>,
    ) -> anyhow::Result<()> {
        for id in spec.dependencies.get("declaration").into_iter().flatten() {
            if let Some(resource) = resources.get(id) {
                let declaration =
                    resource.get::<crate::graph::query::configuration::QueryDeclaration>()?;
                anyhow::ensure!(
                    &declaration.id == spec.descriptor.id(),
                    "query declaration belongs to another component"
                );
                if let Some(cause) = &declaration.failure {
                    return Err(super::GraphError::Reported {
                        cause: cause.clone(),
                    }
                    .into());
                }
                validate_service(
                    spec,
                    resources,
                    "backend",
                    declaration.backend.as_ref(),
                    |provider: &QueryStateStoreResource| &provider.0,
                )?;
            }
        }
        anyhow::ensure!(
            spec.dependencies
                .get("indexes")
                .is_some_and(|resources| resources.len() == 1),
            "query construction requires one state store"
        );
        self.validate_resources(spec, declarations, resources)?;
        {
            let execution = literal_execution(spec)?;
            let registry = spec
                .dependencies
                .get("middleware")
                .into_iter()
                .flatten()
                .find_map(|id| resources.get(id))
                .map(|handle| {
                    handle
                        .get::<QueryMiddlewareResource>()
                        .map(|resource| resource.0.clone())
                })
                .transpose()?;
            super::QueryAuthoring::validate_execution(self, &execution, registry.as_deref())?;
        }
        for id in spec
            .dependencies
            .get("source_progress")
            .into_iter()
            .flatten()
        {
            if let Some(handle) = resources.get(id) {
                let progress = handle.get::<QuerySourceProgressResource>()?;
                if progress.0.graph_id() != graph_id
                    || progress.0.query_id() != spec.descriptor.id()
                {
                    anyhow::bail!("source progress belongs to another graph/query");
                }
            }
        }
        Ok(())
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        let execution = literal_execution(spec)?;
        execution.validate(None)?;
        let literals = spec
            .configuration
            .iter()
            .filter_map(|(key, value)| {
                if let ConfigurationValue::Literal(value) = value {
                    Some((key.clone(), value.clone()))
                } else {
                    None
                }
            })
            .collect();
        // `autoReset` needs a bootstrap provider: a `bootstrap` resource or a
        // connected bootstrap input, which only the graph knows; `start` checks it.
        options(&literals)?;
        if execution.source_transactions.is_some()
            && options(&literals)?.publication != QueryPublicationMode::Atomic
        {
            anyhow::bail!("complete source transactions require atomic publication");
        }
        if spec.descriptor
            != super::QueryAuthoring::query_descriptor(self, spec.descriptor.id().clone())?
        {
            anyhow::bail!("query ports must use the standard graph-change schema");
        }
        let language_value = spec.configuration.get("language").and_then(|value| {
            if let ConfigurationValue::Literal(value) = value {
                Some(value)
            } else {
                None
            }
        });
        let language = language(language_value)?;
        if !matches!(
            spec.configuration.get("language"),
            Some(ConfigurationValue::Reference { .. })
        ) {
            if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("query") {
                parser(language).0.parse(
                    value
                        .as_str()
                        .ok_or_else(|| anyhow::anyhow!("invalid query text"))?,
                )?;
            }
        }
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("stream") {
            StreamId::try_new(
                value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid stream"))?,
            )?;
        }
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("outboxCapacity") {
            if value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .and_then(NonZeroUsize::new)
                .is_none()
            {
                anyhow::bail!("outbox capacity must be a positive representable integer");
            }
        }
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        let construction = super::QueryConstruction::prepare(context)?;
        self.constructor.create_query(construction).await
    }
}

/// The execution settings in a query specification's literal configuration.
fn literal_execution(spec: &ComponentSpecification) -> anyhow::Result<QueryExecutionSettings> {
    drasi_query_common::query_execution_settings(|name| match spec.configuration.get(name) {
        Some(ConfigurationValue::Literal(value)) => Some(value),
        _ => None,
    })
}

/// Check that a declared service dependency binds the same instance its host holds.
fn validate_service<T: std::any::Any + Send + Sync, S: ?Sized>(
    spec: &ComponentSpecification,
    resources: &BTreeMap<super::ResourceId, super::ResourceHandle>,
    name: &str,
    expected: Option<&Arc<S>>,
    inner: impl Fn(&T) -> &Arc<S>,
) -> anyhow::Result<()> {
    let ids = spec
        .dependencies
        .get(name)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    match (expected, ids) {
        (Some(expected), [id]) => {
            if let Some(handle) = resources.get(id) {
                let resource = handle.get::<T>()?;
                if !Arc::ptr_eq(expected, inner(resource.as_ref())) {
                    anyhow::bail!("service dependency {name} differs from its host");
                }
            }
        }
        (None, []) => {}
        _ => anyhow::bail!("service dependency {name} must match its host"),
    }
    Ok(())
}
