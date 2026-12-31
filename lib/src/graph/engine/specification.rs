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

use std::{
    any::{Any, TypeId},
    collections::BTreeMap,
    sync::Arc,
};

use async_trait::async_trait;

use super::{ComponentRole, GraphError, GraphResult};
use crate::graph::{
    component_type::TypeDescription, validate_identifier, ComponentDescriptor, ComponentId,
    FailureDisposition, ReactionCompletion, ResourceId,
};

pub use drasi_contracts::{ConfigurationValue, ImplementationIdentity, PluginIdentity};

/// The settings of a stored configuration object, checked against `schema`
/// (required and unknown fields, value types and constraints). References
/// stay unresolved.
pub(crate) fn configuration_settings(
    schema: &ConfigurationSchema,
    configuration: ConfigurationValue,
) -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
    let settings: BTreeMap<Arc<str>, ConfigurationValue> = match configuration {
        ConfigurationValue::Object(members) => members,
        ConfigurationValue::Literal(serde_json::Value::Object(members)) => members
            .into_iter()
            .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
            .collect(),
        _ => anyhow::bail!("configuration must be an object"),
    };
    schema.validate_values(&settings, &BTreeMap::new(), &BTreeMap::new())?;
    Ok(settings)
}

/// A string resolved from a reference becomes the integer or boolean its
/// position declares, as `${PORT:-5432}` does for an integer field.
fn coerce_reference(value: serde_json::Value, expected: Option<&str>) -> serde_json::Value {
    let serde_json::Value::String(text) = &value else {
        return value;
    };
    let parsed = match expected {
        Some("integer") => text
            .trim()
            .parse::<i64>()
            .map(serde_json::Value::from)
            .or_else(|_| text.trim().parse::<u64>().map(serde_json::Value::from))
            .ok(),
        Some("number") => text
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number),
        Some("boolean") => text
            .trim()
            .parse::<bool>()
            .ok()
            .map(serde_json::Value::from),
        _ => None,
    };
    parsed.unwrap_or(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigurationType {
    Boolean,
    Integer,
    String,
    Object,
    Array,
    Json,
}

impl ConfigurationType {
    fn json_type(self) -> Option<&'static str> {
        match self {
            Self::Boolean => Some("boolean"),
            Self::Integer => Some("integer"),
            Self::String => Some("string"),
            Self::Object => Some("object"),
            Self::Array => Some("array"),
            Self::Json => None,
        }
    }

    fn accepts(self, value: &serde_json::Value) -> bool {
        match self {
            Self::Boolean => value.is_boolean(),
            Self::Integer => value.as_i64().is_some() || value.as_u64().is_some(),
            Self::String => value.is_string(),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::Json => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigurationField {
    pub value_type: ConfigurationType,
    pub required: bool,
    pub secret: bool,
    pub constraint: Option<drasi_contracts::ConfigurationConstraint>,
}

impl ConfigurationField {
    fn accepts(&self, value: &serde_json::Value) -> bool {
        self.value_type.accepts(value)
            && self
                .constraint
                .as_ref()
                .is_none_or(|constraint| constraint.accepts(value))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConfigurationSchema {
    pub fields: BTreeMap<Arc<str>, ConfigurationField>,
    pub allow_additional: bool,
}

impl ConfigurationSchema {
    /// The schema as JSON Schema: each field's type, constraint,
    /// description and markers, the required fields, and whether other
    /// fields are accepted.
    pub fn json_schema(&self) -> serde_json::Value {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for (name, field) in &self.fields {
            let mut schema = field
                .constraint
                .as_ref()
                .map(|constraint| constraint.schema().clone())
                .unwrap_or_default();
            if let Some(json_type) = field.value_type.json_type() {
                schema
                    .entry("type")
                    .or_insert_with(|| serde_json::Value::from(json_type));
            }
            if field.secret {
                schema.insert("writeOnly".into(), true.into());
            }
            properties.insert(name.to_string(), serde_json::Value::Object(schema));
            if field.required {
                required.push(serde_json::Value::from(name.as_ref()));
            }
        }
        serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": self.allow_additional,
        })
    }

    /// Validate unresolved values without fetching configuration or secrets.
    /// Missing resources remain dependencies; supplied declarations and handles
    /// must have the expected role and interface.
    pub fn validate_values(
        &self,
        configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
        declarations: &BTreeMap<ResourceId, ResourcePurpose>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> GraphResult<()> {
        for (key, field) in &self.fields {
            if field.required && !configuration.contains_key(key) {
                return Err(super::topology(format!(
                    "missing configuration field {key}"
                )));
            }
        }
        for (key, value) in configuration {
            validate_identifier("configuration field", key)?;
            let field = self.fields.get(key);
            if field.is_none() && !self.allow_additional {
                return Err(super::topology(format!(
                    "unknown configuration field {key}"
                )));
            }
            let position = field
                .and_then(|field| field.constraint.as_ref())
                .map(|constraint| constraint.position())
                .unwrap_or_default();
            if let Some(field) = field {
                let shape_accepted = match value {
                    ConfigurationValue::Object(_) => matches!(
                        field.value_type,
                        ConfigurationType::Object | ConfigurationType::Json
                    ),
                    ConfigurationValue::Array(_) => matches!(
                        field.value_type,
                        ConfigurationType::Array | ConfigurationType::Json
                    ),
                    ConfigurationValue::Literal(value) => field.accepts(value),
                    _ => true,
                };
                if !shape_accepted {
                    return Err(super::topology(format!("configuration field {key} requires a compatible value or unresolved secret reference")));
                }
            }
            validate_value(
                key,
                value,
                field.is_some_and(|field| field.secret),
                &position,
                declarations,
                resources,
            )?;
        }
        Ok(())
    }

    /// Resolve already validated values using only the supplied resource owners.
    pub async fn resolve_values(
        &self,
        values: &BTreeMap<Arc<str>, ConfigurationValue>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<BTreeMap<Arc<str>, serde_json::Value>, ComponentCreationError> {
        let mut configuration = BTreeMap::new();
        for (key, value) in values {
            let field = self.fields.get(key);
            let position = field
                .and_then(|field| field.constraint.as_ref())
                .map(|constraint| constraint.position())
                .unwrap_or_default();
            let expected = field
                .and_then(|field| field.value_type.json_type())
                .or_else(|| position.json_type());
            let value = resolve_value(value, expected, &position, resources).await?;
            if field.is_some_and(|field| !field.accepts(&value)) {
                return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                    "resolved configuration field {key} has an incompatible type"
                )));
            }
            configuration.insert(key.clone(), value);
        }
        Ok(configuration)
    }
}

/// Validate one value at `path`. `secret` positions accept only secret
/// references; nested positions are secret when the field's constraint marks
/// them `writeOnly`.
fn validate_value(
    path: &str,
    value: &ConfigurationValue,
    secret: bool,
    position: &drasi_contracts::ConfigurationPosition<'_>,
    declarations: &BTreeMap<ResourceId, ResourcePurpose>,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    let secret = secret || position.is_secret();
    let check_reference = |resource: &ResourceId, reference: &str| -> GraphResult<()> {
        validate_identifier("configuration reference", reference)?;
        if let Some(handle) = resources.get(resource) {
            handle
                .get::<ConfigurationResolverResource>()?
                .0
                .validate_reference(reference)
                .map_err(|error| {
                    GraphError::topology_cause("invalid configuration reference", error)
                })?;
        }
        Ok(())
    };
    match value {
        ConfigurationValue::Literal(value) => {
            if secret {
                return Err(super::topology(format!("configuration field {path} requires a compatible value or unresolved secret reference")));
            }
            if let Some(nested) = position.secret_literal(value) {
                return Err(super::topology(format!(
                    "configuration field {path}{nested} is secret and requires a secret reference"
                )));
            }
        }
        ConfigurationValue::Reference {
            resource,
            key: reference,
            secret: secret_reference,
        } => {
            if *secret_reference
                && declarations
                    .get(resource)
                    .is_some_and(|purpose| *purpose != ResourcePurpose::SecretStore)
            {
                return Err(super::topology(
                    "secret references require a secret-store resource",
                ));
            }
            if !secret_reference && (secret || position.contains_secret()) {
                return Err(super::topology(format!(
                    "secret fields require secret references ({path})"
                )));
            }
            check_reference(resource, reference)?;
        }
        ConfigurationValue::Fallback {
            resource,
            key: reference,
            ..
        } => {
            if secret || position.contains_secret() {
                return Err(super::topology(format!(
                    "secret fields require secret references without defaults ({path})"
                )));
            }
            check_reference(resource, reference)?;
        }
        ConfigurationValue::Object(members) => {
            if secret {
                return Err(super::topology(format!(
                    "secret fields require secret references ({path})"
                )));
            }
            for (name, value) in members {
                validate_value(
                    &format!("{path}.{name}"),
                    value,
                    false,
                    &position.member(name),
                    declarations,
                    resources,
                )?;
            }
        }
        ConfigurationValue::Array(items) => {
            if secret {
                return Err(super::topology(format!(
                    "secret fields require secret references ({path})"
                )));
            }
            let item = position.item();
            for (index, value) in items.iter().enumerate() {
                validate_value(
                    &format!("{path}[{index}]"),
                    value,
                    false,
                    &item,
                    declarations,
                    resources,
                )?;
            }
        }
    }
    Ok(())
}

/// Resolve one value, building composites from their resolved members.
fn resolve_value<'a>(
    value: &'a ConfigurationValue,
    expected: Option<&'a str>,
    position: &'a drasi_contracts::ConfigurationPosition<'a>,
    resources: &'a BTreeMap<ResourceId, ResourceHandle>,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<serde_json::Value, ComponentCreationError>>
            + Send
            + 'a,
    >,
> {
    Box::pin(async move {
        let resolver = |resource: &ResourceId| {
            Ok::<_, ComponentCreationError>(
                resources
                    .get(resource)
                    .ok_or_else(|| {
                        ComponentCreationError::retryable(anyhow::anyhow!(
                            "resource {resource} is not realized"
                        ))
                    })?
                    .get::<ConfigurationResolverResource>()
                    .map_err(ComponentCreationError::terminal)?
                    .0
                    .clone(),
            )
        };
        // A resolver that classifies its failure (for example a secret that
        // does not exist) keeps that class.
        let classify = |resource: &ResourceId, key: &str, error: anyhow::Error| {
            let kind = drasi_contracts::failure_kind(&error);
            let store = crate::lib_core::api::state::resource_name(resource);
            let error = error.context(format!("cannot read `{key}` from {store}"));
            match kind {
                Some(kind) if !kind.is_retryable() => ComponentCreationError::terminal(error),
                _ => ComponentCreationError::retryable(error),
            }
        };
        Ok(match value {
            ConfigurationValue::Literal(value) => value.clone(),
            ConfigurationValue::Reference { resource, key, .. } => coerce_reference(
                resolver(resource)?
                    .resolve(key)
                    .await
                    .map_err(|error| classify(resource, key, error))?,
                expected,
            ),
            ConfigurationValue::Fallback {
                resource,
                key,
                default,
            } => coerce_reference(
                resolver(resource)?
                    .resolve_optional(key)
                    .await
                    .map_err(|error| classify(resource, key, error))?
                    .unwrap_or_else(|| default.clone()),
                expected,
            ),
            ConfigurationValue::Object(members) => {
                let mut object = serde_json::Map::new();
                for (name, value) in members {
                    let member = position.member(name);
                    let resolved =
                        resolve_value(value, member.json_type(), &member, resources).await?;
                    object.insert(name.to_string(), resolved);
                }
                serde_json::Value::Object(object)
            }
            ConfigurationValue::Array(items) => {
                let item = position.item();
                let mut resolved = Vec::with_capacity(items.len());
                for value in items {
                    resolved.push(resolve_value(value, item.json_type(), &item, resources).await?);
                }
                serde_json::Value::Array(resolved)
            }
        })
    })
}

/// What a resource is to the component or resource bound to it.
///
/// A state store, a secret store and an identity provider are the resources
/// a definition declares (their kinds implement the three resource roles,
/// [`drasi_contracts::Role`]); the other purposes are what DrasiLib and a
/// host build for a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResourcePurpose {
    Bootstrap,
    Middleware,
    Identity,
    /// A state store: what `stateStores` declares and `stateStore` names.
    StateStore,
    SecretStore,
    /// State kept in a state store: a component's processing state.
    State,
    Checkpoint,
    Outbox,
    Component,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResourceOwnership {
    Graph,
    Borrowed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResourceSpecification {
    pub id: ResourceId,
    pub purpose: ResourcePurpose,
    pub ownership: ResourceOwnership,
    /// An unresolved external binding, never a live handle or credentials.
    pub binding: Arc<str>,
}

#[async_trait]
pub trait ResourceCleanup: Send + Sync {
    async fn shutdown(&self) -> anyhow::Result<()>;
}

/// Constructs a resource after reconciliation has retired its previous owner.
/// Construction has a 30-second deadline. Implementations must clean
/// up partially acquired resources if construction fails or is cancelled.
#[async_trait]
pub trait ResourceConstructor: Send + Sync {
    async fn construct(&self) -> anyhow::Result<ResourceHandle>;

    /// Only declared dependencies are supplied, after successful construction.
    /// Dependency-aware providers must opt in instead of silently ignoring them.
    async fn construct_with_dependencies(
        &self,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        anyhow::ensure!(
            dependencies.is_empty(),
            "resource constructor does not support dependencies"
        );
        self.construct().await
    }
}

/// An actual constructed resource, held separately from desired specifications.
/// Catalogue requirements can validate its concrete Rust type during preflight.
#[derive(Clone)]
pub struct ResourceHandle {
    purpose: ResourcePurpose,
    value: Arc<dyn Any + Send + Sync>,
    cleanup: Option<Arc<dyn ResourceCleanup>>,
    /// Whether the cleanup has succeeded. Every clone shares it, because two owners can
    /// hold the same resource: who supplied it, and the reconciliation that was to take it.
    cleaned: Arc<tokio::sync::Mutex<bool>>,
    identity: Option<Arc<dyn ResourceIdentity>>,
    telemetry_owner: Option<Arc<crate::observability::ComponentObservations>>,
}

trait ResourceIdentity: Send + Sync {
    fn as_any(&self) -> &dyn Any;
    fn same_identity(&self, other: &dyn ResourceIdentity) -> bool;
}

struct SharedResourceIdentity<T: ?Sized>(Arc<T>);

impl<T: ?Sized + Send + Sync + 'static> ResourceIdentity for SharedResourceIdentity<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn same_identity(&self, other: &dyn ResourceIdentity) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|other| Arc::ptr_eq(&self.0, &other.0))
    }
}

#[derive(Clone)]
pub(crate) struct WeakResourceHandle {
    purpose: ResourcePurpose,
    value: std::sync::Weak<dyn Any + Send + Sync>,
    cleanup: Option<std::sync::Weak<dyn ResourceCleanup>>,
    cleaned: Arc<tokio::sync::Mutex<bool>>,
    identity: Option<std::sync::Weak<dyn ResourceIdentity>>,
    telemetry_owner: Option<std::sync::Weak<crate::observability::ComponentObservations>>,
}

impl WeakResourceHandle {
    pub(crate) fn upgrade(&self) -> Option<ResourceHandle> {
        Some(ResourceHandle {
            purpose: self.purpose,
            value: self.value.upgrade()?,
            cleanup: match &self.cleanup {
                Some(cleanup) => Some(cleanup.upgrade()?),
                None => None,
            },
            cleaned: self.cleaned.clone(),
            identity: match &self.identity {
                Some(identity) => Some(identity.upgrade()?),
                None => None,
            },
            telemetry_owner: match &self.telemetry_owner {
                Some(owner) => Some(owner.upgrade()?),
                None => None,
            },
        })
    }
}

impl ResourceHandle {
    pub(crate) fn downgrade(&self) -> WeakResourceHandle {
        WeakResourceHandle {
            purpose: self.purpose,
            value: Arc::downgrade(&self.value),
            cleanup: self.cleanup.as_ref().map(Arc::downgrade),
            cleaned: self.cleaned.clone(),
            identity: self.identity.as_ref().map(Arc::downgrade),
            telemetry_owner: self.telemetry_owner.as_ref().map(Arc::downgrade),
        }
    }
    pub fn new<T: Any + Send + Sync>(purpose: ResourcePurpose, value: Arc<T>) -> Self {
        Self {
            purpose,
            value,
            cleanup: None,
            cleaned: Arc::default(),
            identity: None,
            telemetry_owner: None,
        }
    }

    /// Identify the actual shared instance behind a binding wrapper.
    ///
    /// The handle retains this `Arc`; identity is compared with typed
    /// `Arc::ptr_eq`, never an unowned address or configuration value.
    /// Without this identity, the binding's own `Arc` is used.
    /// This does not change binding identity or transfer cleanup ownership.
    pub fn with_shared_identity<T: ?Sized + Send + Sync + 'static>(
        mut self,
        instance: Arc<T>,
    ) -> Self {
        self.identity = Some(Arc::new(SharedResourceIdentity(instance)));
        self
    }

    pub fn with_cleanup(mut self, cleanup: Arc<dyn ResourceCleanup>) -> Self {
        self.cleanup = Some(cleanup);
        self.cleaned = Arc::default();
        self
    }

    pub(super) fn with_telemetry_owner(
        mut self,
        owner: Arc<crate::observability::ComponentObservations>,
    ) -> Self {
        if self.telemetry_owner.is_none() {
            self.telemetry_owner = Some(owner);
        }
        self
    }

    pub fn purpose(&self) -> ResourcePurpose {
        self.purpose
    }

    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.value, &other.value)
    }

    pub(crate) fn same_shared_instance(&self, other: &Self) -> bool {
        self.purpose == other.purpose
            && self.value.as_ref().type_id() == other.value.as_ref().type_id()
            && (self.same_instance(other)
                || match (&self.identity, &other.identity) {
                    (Some(left), Some(right)) => left.same_identity(right.as_ref()),
                    _ => false,
                })
    }

    pub fn get<T: Any + Send + Sync>(&self) -> GraphResult<Arc<T>> {
        self.value.clone().downcast().map_err(|_| {
            GraphError::topology("constructed resource has an incompatible concrete interface")
        })
    }

    /// Calls the cleanup, until it succeeds once: after that it is not called again, through
    /// whichever clone. One that failed or was cancelled is called again. A call waits for
    /// the one that goes on.
    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        if let Some(cleanup) = &self.cleanup {
            let mut cleaned = self.cleaned.lock().await;
            if !*cleaned {
                cleanup.shutdown().await?;
                *cleaned = true;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResourceRequirement {
    pub(crate) purpose: ResourcePurpose,
    pub(crate) minimum: usize,
    pub(crate) maximum: Option<usize>,
    pub(crate) concrete_type: Option<TypeId>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ComponentSpecification {
    pub descriptor: ComponentDescriptor,
    pub role: ComponentRole,
    pub completion: Option<ReactionCompletion>,
    pub implementation: ImplementationIdentity,
    pub configuration_version: u32,
    pub configuration: BTreeMap<Arc<str>, ConfigurationValue>,
    pub dependencies: BTreeMap<Arc<str>, Vec<ResourceId>>,
}

#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct ComponentCreationError {
    pub disposition: FailureDisposition,
    #[source]
    pub source: anyhow::Error,
}

impl ComponentCreationError {
    pub fn retryable(source: impl Into<anyhow::Error>) -> Self {
        Self {
            disposition: FailureDisposition::Retryable,
            source: source.into(),
        }
    }

    pub fn terminal(source: impl Into<anyhow::Error>) -> Self {
        Self {
            disposition: FailureDisposition::Terminal,
            source: source.into(),
        }
    }
}

/// A resolution failure is retryable unless the resolver classifies it as a
/// terminal `LifecycleError` (for example a secret that does not exist).
#[async_trait]
pub trait ConfigurationResolver: Send + Sync {
    /// Pure reference validation; do not fetch external values here.
    fn validate_reference(&self, key: &str) -> anyhow::Result<()>;
    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value>;
    /// Resolve a key that may be unset: `None` selects a
    /// [`ConfigurationValue::Fallback`] default. Resolvers whose keys are
    /// never optional keep the default, which treats every key as required.
    async fn resolve_optional(&self, key: &str) -> anyhow::Result<Option<serde_json::Value>> {
        self.resolve(key).await.map(Some)
    }
}

pub struct ConfigurationResolverResource(pub Arc<dyn ConfigurationResolver>);

/// Resolved settings as one JSON value.
pub(super) fn settings_value(
    settings: &BTreeMap<Arc<str>, serde_json::Value>,
) -> serde_json::Value {
    let settings = settings.iter();
    serde_json::Value::Object(
        settings
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect(),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ComponentUpdateExecution {
    pub(crate) operation_id: Arc<str>,
    pub(crate) plan: crate::management::UpdatePlan,
    pub(crate) current: Arc<ComponentSpecification>,
    pub(crate) proposed: Arc<ComponentSpecification>,
    pub(crate) require_confirmation: bool,
    /// The store in memory of the object leaves, or is another one under its name. No
    /// resource says so: such a store is a part of the graph.
    pub(crate) loses_its_store: bool,
}

impl ComponentUpdateExecution {
    /// Whether the component begins again with its new object (G6).
    pub(crate) fn loses_data(&self) -> bool {
        self.plan.loses == drasi_contracts::contract::Loss::Data
    }
}

pub(super) fn validate_specification(
    spec: &ComponentSpecification,
    component_type: &dyn TypeDescription,
    declarations: &BTreeMap<ResourceId, ResourceSpecification>,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    spec.implementation.validate()?;
    if (spec.role == ComponentRole::Reaction) != spec.completion.is_some() {
        return Err(super::topology(
            "only reaction specifications declare a required completion boundary",
        ));
    }
    let descriptor = component_type.descriptor();
    if descriptor.implementation != spec.implementation
        || descriptor.role != spec.role
        || descriptor.configuration_version != spec.configuration_version
        || spec.configuration_version == 0
    {
        return Err(super::topology(
            "the kind, the role or the configuration version is not the one of the component type",
        ));
    }
    descriptor.configuration.validate_values(
        &spec.configuration,
        &declarations
            .iter()
            .map(|(id, declaration)| (id.clone(), declaration.purpose))
            .collect(),
        resources,
    )?;
    for (slot, requirement) in &descriptor.dependencies {
        validate_identifier("dependency slot", slot)?;
        let dependencies = spec
            .dependencies
            .get(slot)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if dependencies.len() < requirement.minimum
            || requirement.maximum.is_some_and(|maximum| {
                maximum < requirement.minimum || dependencies.len() > maximum
            })
        {
            return Err(super::topology(format!(
                "dependency cardinality mismatch for {slot}"
            )));
        }
        let mut unique = std::collections::BTreeSet::new();
        for id in dependencies {
            if !unique.insert(id)
                || declarations
                    .get(id)
                    .is_some_and(|declaration| declaration.purpose != requirement.purpose)
            {
                return Err(super::topology(format!(
                    "duplicate or incompatible dependency {slot}"
                )));
            }
            if let Some(handle) = resources.get(id) {
                if requirement
                    .concrete_type
                    .is_some_and(|expected| expected != handle.value.as_ref().type_id())
                {
                    return Err(super::topology(format!(
                        "resource {id} has an incompatible concrete interface"
                    )));
                }
            }
        }
    }
    if spec
        .dependencies
        .keys()
        .any(|slot| !descriptor.dependencies.contains_key(slot))
    {
        return Err(super::topology("the component type has no such slot"));
    }
    Ok(())
}

/// A refusal of a build's configuration, naming the setting it refuses and
/// the references written in that setting, as resolved for the build
/// (3.10); any other error is returned as it is.
fn refused_for_build(
    specification: &ComponentSpecification,
    error: anyhow::Error,
) -> anyhow::Error {
    fn written(value: &ConfigurationValue, found: &mut Vec<String>) {
        match value {
            ConfigurationValue::Literal(_) | ConfigurationValue::Reference { secret: true, .. } => {
            }
            ConfigurationValue::Reference { key, .. }
            | ConfigurationValue::Fallback { key, .. } => {
                found.push(format!("`${{{key}}}`"));
            }
            ConfigurationValue::Object(members) => {
                for member in members.values() {
                    written(member, found);
                }
            }
            ConfigurationValue::Array(items) => {
                for item in items {
                    written(item, found);
                }
            }
        }
    }
    let Some(refusal) = drasi_contracts::ConfigurationRefusal::of(&error).cloned() else {
        return error;
    };
    let top = refusal
        .field
        .as_deref()
        .map(|field| field.split(['.', '[']).next().unwrap_or(field));
    let mut references = Vec::new();
    for (name, value) in &specification.configuration {
        if top.is_none_or(|top| top == name.as_ref()) {
            written(value, &mut references);
        }
    }
    let setting = refusal
        .field
        .as_deref()
        .map_or_else(String::new, |field| format!(" at `{field}`"));
    let message = if references.is_empty() {
        format!("the configuration is refused{setting}: {}", refusal.message)
    } else {
        format!(
            "the configuration is refused{setting} with {} as resolved for this build: {}",
            references.join(", "),
            refusal.message
        )
    };
    error.context(message)
}

/// Check point 2 at each build of a component (5.5): what this process provides in the
/// scope of the component is checked again. Configuration management installs it; a
/// mismatch fails the creation of that component, and the rest proceed.
pub(crate) trait CreationCheck: Send + Sync {
    /// Checks the scope of `component` for its build. `of_the_change` says that the build is
    /// one of the open all-or-nothing change, and not of the configuration from before it.
    ///
    /// # Errors
    ///
    /// Returns what the scope does not provide, each with its rule.
    fn check(&self, component: &ComponentId, of_the_change: bool) -> anyhow::Result<()>;
}

/// Where the creation check is installed; shared by the runtime and its
/// graph so that configuration management can install it after the graph is
/// built.
pub(crate) type CreationCheckSlot = Arc<std::sync::RwLock<Option<Arc<dyn CreationCheck>>>>;

/// Has `ask` check the settings `resolved` of a build of `specification`: its secrets are
/// placeholders, so no message can hold the value of one. A refusal of a placeholder is no
/// rule about that secret: `ask` then gets the secret that this build resolved, so its rule
/// judges the secret and never the name of the reference.
///
/// # Errors
///
/// Returns the refusal, with the references in the setting that it names.
pub(crate) fn check_for_build(
    specification: &ComponentSpecification,
    resolved: &BTreeMap<Arc<str>, serde_json::Value>,
    ask: impl Fn(&BTreeMap<Arc<str>, serde_json::Value>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut unresolved = Vec::new();
    let placeholders = secret_placeholders(&specification.configuration, resolved, &mut unresolved);
    match ask(&placeholders) {
        Err(error)
            if drasi_contracts::ConfigurationRefusal::of(&error)
                .is_some_and(|refusal| refused_at_placeholder(refusal, &unresolved)) =>
        {
            ask(resolved)
        }
        checked => checked,
    }
    .map_err(|error| refused_for_build(specification, error))
}

/// Whether `refusal` is of a secret's placeholder: it names a setting at or
/// inside one of the JSON pointers `unresolved`. A refusal that names no
/// setting is never of one: a rule about a secret names its setting.
pub(crate) fn refused_at_placeholder(
    refusal: &drasi_contracts::ConfigurationRefusal,
    unresolved: &[String],
) -> bool {
    let Some(field) = refusal.field.as_deref() else {
        return false;
    };
    // `a.b[0]` as the JSON pointer `/a/b/0`.
    let pointer: String = field
        .split('.')
        .flat_map(|part| part.split('['))
        .map(|token| {
            format!(
                "/{}",
                crate::management::references::escape(token.trim_end_matches(']'))
            )
        })
        .collect();
    unresolved.iter().any(|place| {
        pointer == *place
            || pointer
                .strip_prefix(place.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// `resolved` with each secret reference of `configuration` given as its
/// placeholder (the reference as written), and the JSON pointer of each
/// added to `unresolved`.
fn secret_placeholders(
    configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
    resolved: &BTreeMap<Arc<str>, serde_json::Value>,
    unresolved: &mut Vec<String>,
) -> BTreeMap<Arc<str>, serde_json::Value> {
    fn mask(
        value: &ConfigurationValue,
        resolved: Option<&serde_json::Value>,
        pointer: String,
        unresolved: &mut Vec<String>,
    ) -> Option<serde_json::Value> {
        match value {
            ConfigurationValue::Reference {
                key, secret: true, ..
            } => {
                unresolved.push(pointer);
                Some(serde_json::Value::String(format!("${{{key}}}")))
            }
            ConfigurationValue::Object(members) => {
                let mut object = resolved.and_then(|value| value.as_object()).cloned()?;
                for (name, member) in members {
                    let child =
                        format!("{pointer}/{}", crate::management::references::escape(name));
                    if let Some(masked) = mask(member, object.get(name.as_ref()), child, unresolved)
                    {
                        object.insert(name.to_string(), masked);
                    }
                }
                Some(serde_json::Value::Object(object))
            }
            ConfigurationValue::Array(items) => {
                let mut array = resolved.and_then(|value| value.as_array()).cloned()?;
                for (index, item) in items.iter().enumerate() {
                    if let Some(masked) = mask(
                        item,
                        array.get(index),
                        format!("{pointer}/{index}"),
                        unresolved,
                    ) {
                        if let Some(slot) = array.get_mut(index) {
                            *slot = masked;
                        }
                    }
                }
                Some(serde_json::Value::Array(array))
            }
            _ => resolved.cloned(),
        }
    }
    resolved
        .iter()
        .map(|(name, value)| {
            let masked = configuration.get(name).and_then(|written| {
                mask(
                    written,
                    Some(value),
                    format!("/{}", crate::management::references::escape(name)),
                    unresolved,
                )
            });
            (name.clone(), masked.unwrap_or_else(|| value.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests;
