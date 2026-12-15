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

use super::{ComponentRole, EdgeDefinition, Endpoint, GraphError, GraphResult, NodeObject};
use crate::graph::{
    validate_identifier, ComponentDescriptor, ComponentGeneration, ComponentId, ComponentName,
    ContinuousModel, FailureDisposition, OutputEndpoint, Reaction, ReactionCompletion, ResourceId,
    Source, StreamId,
};

pub use drasi_contracts::{
    ConfigurationValue, ImplementationIdentity, InputBinding, PluginIdentity,
    PortFormatAlternative, PortFormatCatalogue, PortPrimaries, PORT_FORMATS_KEY,
};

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

/// The literal value of the setting `name`, which decides something a
/// reference cannot: the component's ports or its identity.
pub(crate) fn literal_setting<'a>(
    settings: &'a BTreeMap<Arc<str>, ConfigurationValue>,
    name: &str,
    decides: &str,
) -> anyhow::Result<Option<&'a serde_json::Value>> {
    match settings.get(name) {
        None => Ok(None),
        Some(ConfigurationValue::Literal(value)) => Ok(Some(value)),
        Some(_) => anyhow::bail!(
            "configuration field {name} decides {decides} and cannot take a reference"
        ),
    }
}

/// The configuration of a factory that takes only literal values; a
/// reference is refused, naming its field.
pub(crate) fn literal_configuration(
    configuration: ConfigurationValue,
) -> anyhow::Result<serde_json::Value> {
    if let Some(path) = configuration.first_reference() {
        anyhow::bail!(
            "configuration field {} cannot take a reference; this factory takes literal values only",
            if path.is_empty() { "configuration" } else { path.as_str() }
        );
    }
    configuration
        .literal()
        .ok_or_else(|| anyhow::anyhow!("configuration holds a reference"))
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
    ComponentId,
    ComponentName,
    Object,
    Array,
    Json,
}

impl ConfigurationType {
    fn json_type(self) -> Option<&'static str> {
        match self {
            Self::Boolean => Some("boolean"),
            Self::Integer => Some("integer"),
            Self::String | Self::ComponentId | Self::ComponentName => Some("string"),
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
            Self::ComponentId => value
                .as_str()
                .is_some_and(|text| super::ComponentId::try_new(text).is_ok()),
            Self::ComponentName => value
                .as_str()
                .is_some_and(|text| super::ComponentName::try_new(text).is_ok()),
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
    /// A setting described for a definition's author: its type, whether it
    /// is required, its description and any further schema keywords of its
    /// value, such as an `enum` or a marker (`x-drasi-derived`).
    ///
    /// # Errors
    ///
    /// Returns an error when `keywords` is not an inline schema object.
    pub fn described(
        value_type: ConfigurationType,
        required: bool,
        description: &str,
        keywords: serde_json::Value,
    ) -> anyhow::Result<Self> {
        let mut schema = match keywords {
            serde_json::Value::Object(schema) => schema,
            serde_json::Value::Null => serde_json::Map::new(),
            _ => anyhow::bail!("schema keywords must be an object"),
        };
        schema.insert("description".into(), description.into());
        if let Some(json_type) = value_type.json_type() {
            schema
                .entry("type")
                .or_insert_with(|| serde_json::Value::from(json_type));
        }
        Ok(Self {
            value_type,
            required,
            secret: false,
            constraint: Some(drasi_contracts::ConfigurationConstraint::try_new(
                serde_json::Value::Object(schema),
            )?),
        })
    }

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

    /// Declare the optional literal `ports` field a factory needs to accept
    /// per-port format overrides. See [`ComponentFactory::port_formats`].
    pub fn with_port_formats(mut self) -> Self {
        self.fields.insert(
            Arc::from(PORT_FORMATS_KEY),
            ConfigurationField {
                value_type: ConfigurationType::Object,
                required: false,
                secret: false,
                constraint: None,
            },
        );
        self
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
        let classify = |error: anyhow::Error| match drasi_contracts::failure_kind(&error) {
            Some(kind) if !kind.is_retryable() => ComponentCreationError::terminal(error),
            _ => ComponentCreationError::retryable(error),
        };
        Ok(match value {
            ConfigurationValue::Literal(value) => value.clone(),
            ConfigurationValue::Reference { resource, key, .. } => coerce_reference(
                resolver(resource)?.resolve(key).await.map_err(classify)?,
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
                    .map_err(classify)?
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

/// What a resource is to the component, pipe or resource bound to it.
///
/// A state store, a secret store and an identity provider are the resources
/// a definition declares (their kinds implement the three resource roles,
/// [`drasi_contracts::Role`]); the other purposes are what DrasiLib and a
/// host build for a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResourcePurpose {
    Bootstrap,
    Middleware,
    Inspection,
    Identity,
    /// A state store: what `stateStores` declares and `stateStore` names.
    StateStore,
    SecretStore,
    /// State kept in a state store: a component's processing state, a
    /// channel's journal, a retained pipe's history, an admission journal.
    State,
    Pipe,
    Checkpoint,
    Outbox,
    FutureQueue,
    OutputCatalogue,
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
    identity: Option<Arc<dyn ResourceIdentity>>,
    claims: Arc<[drasi_contracts::Claim]>,
    telemetry_owner: Option<Arc<crate::observability::ComponentObservations>>,
}

trait ResourceIdentity: Send + Sync {
    fn as_any(&self) -> &dyn Any;
    fn same_identity(&self, other: &dyn ResourceIdentity) -> bool;
    fn downgrade(&self) -> Box<dyn WeakResourceIdentity>;
}

trait WeakResourceIdentity: Send + Sync {
    fn same_identity(&self, other: &dyn ResourceIdentity) -> bool;
}

struct WeakSharedResourceIdentity<T: ?Sized>(std::sync::Weak<T>);
impl<T: ?Sized + Send + Sync + 'static> WeakResourceIdentity for WeakSharedResourceIdentity<T> {
    fn same_identity(&self, other: &dyn ResourceIdentity) -> bool {
        other
            .as_any()
            .downcast_ref::<SharedResourceIdentity<T>>()
            .is_some_and(|other| std::sync::Weak::ptr_eq(&self.0, &Arc::downgrade(&other.0)))
    }
}

pub(super) struct ResourceScopeIdentity {
    purpose: ResourcePurpose,
    concrete: TypeId,
    value: std::sync::Weak<dyn Any + Send + Sync>,
    identity: Option<Box<dyn WeakResourceIdentity>>,
}

impl ResourceScopeIdentity {
    pub(super) fn matches(&self, other: &ResourceHandle) -> bool {
        self.purpose == other.purpose
            && self.concrete == other.value.as_ref().type_id()
            && (std::sync::Weak::ptr_eq(&self.value, &Arc::downgrade(&other.value))
                || self
                    .identity
                    .as_ref()
                    .zip(other.identity.as_ref())
                    .is_some_and(|(left, right)| left.same_identity(right.as_ref())))
    }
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

    fn downgrade(&self) -> Box<dyn WeakResourceIdentity> {
        Box::new(WeakSharedResourceIdentity(Arc::downgrade(&self.0)))
    }
}

#[derive(Clone)]
pub(crate) struct WeakResourceHandle {
    purpose: ResourcePurpose,
    value: std::sync::Weak<dyn Any + Send + Sync>,
    cleanup: Option<std::sync::Weak<dyn ResourceCleanup>>,
    identity: Option<std::sync::Weak<dyn ResourceIdentity>>,
    claims: Arc<[drasi_contracts::Claim]>,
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
            identity: match &self.identity {
                Some(identity) => Some(identity.upgrade()?),
                None => None,
            },
            claims: self.claims.clone(),
            telemetry_owner: match &self.telemetry_owner {
                Some(owner) => Some(owner.upgrade()?),
                None => None,
            },
        })
    }
}

impl ResourceHandle {
    pub(super) fn scope_identity(&self) -> ResourceScopeIdentity {
        ResourceScopeIdentity {
            purpose: self.purpose,
            concrete: self.value.as_ref().type_id(),
            value: Arc::downgrade(&self.value),
            identity: self.identity.as_ref().map(|identity| identity.downgrade()),
        }
    }

    pub(crate) fn downgrade(&self) -> WeakResourceHandle {
        WeakResourceHandle {
            purpose: self.purpose,
            value: Arc::downgrade(&self.value),
            cleanup: self.cleanup.as_ref().map(Arc::downgrade),
            identity: self.identity.as_ref().map(Arc::downgrade),
            claims: self.claims.clone(),
            telemetry_owner: self.telemetry_owner.as_ref().map(Arc::downgrade),
        }
    }
    pub fn new<T: Any + Send + Sync>(purpose: ResourcePurpose, value: Arc<T>) -> Self {
        Self {
            purpose,
            value,
            cleanup: None,
            identity: None,
            claims: Arc::from([]),
            telemetry_owner: None,
        }
    }

    /// Declare what this resource provides: its claims, at the resource
    /// itself. A capability that is not claimed satisfies no component
    /// requirement.
    pub fn with_claims(mut self, claims: impl IntoIterator<Item = drasi_contracts::Claim>) -> Self {
        self.claims = claims.into_iter().collect();
        self
    }

    /// Declare whether this resource provides `persistence`: whether its
    /// committed data survives a process restart.
    pub fn with_persistence(self, persistent: bool) -> Self {
        self.with_claims(
            persistent.then(|| {
                drasi_contracts::Claim::component(drasi_contracts::Capability::Persistence)
            }),
        )
    }

    /// What this resource provides.
    pub fn claims(&self) -> &[drasi_contracts::Claim] {
        &self.claims
    }

    /// Identify the actual shared instance behind a binding wrapper.
    ///
    /// The handle retains this `Arc`; identity is compared with typed
    /// `Arc::ptr_eq`, never an unowned address or configuration value. Reports
    /// can share an instance only when their roles and concrete binding types
    /// also agree. Without this identity, the binding's own `Arc` is used.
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

    pub fn has_cleanup(&self) -> bool {
        self.cleanup.is_some()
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

    pub(crate) fn is<T: Any + Send + Sync>(&self) -> bool {
        self.value.is::<T>()
    }

    pub fn get<T: Any + Send + Sync>(&self) -> GraphResult<Arc<T>> {
        self.value.clone().downcast().map_err(|_| {
            GraphError::topology("constructed resource has an incompatible concrete interface")
        })
    }

    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        if let Some(cleanup) = &self.cleanup {
            cleanup.shutdown().await?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ResourceRequirement {
    pub purpose: ResourcePurpose,
    pub minimum: usize,
    pub maximum: Option<usize>,
    pub concrete_type: Option<TypeId>,
}

impl ResourceRequirement {
    pub fn exactly_one<T: Any>(purpose: ResourcePurpose) -> Self {
        Self {
            purpose,
            minimum: 1,
            maximum: Some(1),
            concrete_type: Some(TypeId::of::<T>()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FactoryDescriptor {
    pub implementation: ImplementationIdentity,
    pub role: ComponentRole,
    pub configuration_version: u32,
    pub configuration: ConfigurationSchema,
    pub dependencies: BTreeMap<Arc<str>, ResourceRequirement>,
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

pub struct ConstructedComponent(pub(super) NodeObject);

impl ConstructedComponent {
    pub(crate) fn descriptor(&self) -> &ComponentDescriptor {
        self.0.descriptor()
    }

    pub fn source(source: Box<dyn Source>) -> Self {
        Self(NodeObject::Source(source))
    }
    pub fn continuous_model(model: Box<dyn ContinuousModel>) -> Self {
        Self(NodeObject::ContinuousModel(model))
    }
    pub fn reaction(reaction: Box<dyn Reaction>) -> Self {
        Self(NodeObject::Reaction(reaction))
    }
    pub fn service(service: Box<dyn crate::graph::Service>) -> Self {
        Self(NodeObject::Service(service))
    }
    pub fn bootstrap_provider(provider: Box<dyn crate::graph::BootstrapProvider>) -> Self {
        Self(NodeObject::BootstrapProvider(provider))
    }
}

/// Construction is distinct from activation. Implementations must be cancellation
/// safe and must not start data processing from `create`.
#[async_trait]
pub trait ComponentFactory: Send + Sync {
    fn descriptor(&self) -> &FactoryDescriptor;
    /// The JSON Schema this factory publishes for its configuration, with
    /// each setting's description, default and further details, which a
    /// graph definition's schema composes
    /// ([`crate::definition::definition_schema`]). The default is the
    /// descriptor's configuration schema.
    fn configuration_json_schema(&self) -> serde_json::Value {
        self.descriptor().configuration.json_schema()
    }
    fn query_authoring(&self) -> Option<&dyn crate::graph::QueryAuthoring> {
        None
    }
    /// Ports this factory can describe and the formats it actually implements
    /// for each. When present, the graph checks before construction that a
    /// specification's declared ports are exactly those its literal `ports`
    /// configuration resolves to, and rejects unsupported formats or ports.
    /// The factory must also declare the `ports` field
    /// ([`ConfigurationSchema::with_port_formats`]) and use
    /// [`PortFormatCatalogue::describe`] in `specification_from_config`.
    fn port_formats(&self) -> Option<&PortFormatCatalogue> {
        None
    }
    /// The factory's designated primary input and output, used to resolve
    /// shorthand endpoints that name a component without a port. Designations
    /// name ports by id, are validated against every specification's declared
    /// ports before construction, and are unaffected by format overrides. With
    /// none, a shorthand resolves only a direction's single port, never a guess
    /// among several ([`PortPrimaries::resolve`]).
    fn primary_ports(&self) -> PortPrimaries {
        PortPrimaries::default()
    }
    /// The namespace the records of `port` carry, for a component described
    /// by `specification`. A definition can name the port at a position
    /// marked `x-drasi-ref: namespace` only when this declares one; the
    /// default declares none.
    fn record_namespace(
        &self,
        _specification: &ComponentSpecification,
        _port: &crate::graph::PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        None
    }
    /// The output ports of a component described by `specification` whose
    /// current results can be read ([`drasi_contracts::QueryViewProvider`]):
    /// its ports with query reads. The default declares none.
    fn query_read_ports(
        &self,
        _specification: &ComponentSpecification,
    ) -> Vec<crate::graph::PortId> {
        Vec::new()
    }
    /// Whether this factory's kind can be a step of a
    /// `drasi.continuous-model/transaction`: the host's transactional
    /// registry builds it inside the transaction's commit. The default is no.
    /// The kind's inventory of external state it owns, for orphan pruning;
    /// present only for a kind that erases external state on deletion.
    fn owned_state(&self) -> Option<&dyn crate::graph::OwnedStateInventory> {
        None
    }
    fn transactional_step(&self) -> bool {
        false
    }
    /// Whether this bootstrap provider factory is paired with the source it
    /// serves: it reads the source's own settings and hands the source its
    /// coordinated starting state. A graph definition does not make a
    /// subscriber of such a source wait for it to run. The default is no.
    fn pairs_with_source(&self) -> bool {
        false
    }
    /// The dependency slots a graph definition binds for this factory's
    /// components, by name. The default is every dependency the descriptor
    /// declares; a factory whose descriptor also accepts resources of
    /// another construction path publishes only its own slots.
    fn dependency_slots(&self) -> &BTreeMap<Arc<str>, ResourceRequirement> {
        &self.descriptor().dependencies
    }
    /// Describe a stored configuration (literals, and references at any
    /// depth, which stay unresolved) using the factory's actual ports and
    /// schemas, without constructing a component, opening resources or
    /// starting workers. The caller supplies resource dependencies before
    /// validation.
    fn specification_from_config(
        &self,
        _id: ComponentId,
        _configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        anyhow::bail!(
            "factory '{}' does not support configuration-only descriptions; use an explicit component specification",
            self.descriptor().implementation.name
        )
    }
    /// Executable schemas needed to persist/replay this factory's records.
    /// This is metadata discovery, not component construction or I/O.
    fn record_schemas(&self) -> Vec<Arc<crate::graph::Schema>> {
        Vec::new()
    }
    /// Whether this registered factory rebuilds its components' own state
    /// during controlled startup, from a starting state with a consistent
    /// handover, without processing live inputs. A state change of such a
    /// component is planned as a rebootstrap (7.3); any other factory's is a
    /// reset, which needs no support.
    fn supports_state_reconstruction(&self) -> bool {
        false
    }
    /// The retained-object boundaries (InPlace, Restart) a live component
    /// built from `specification` takes changes at, as the kind declares
    /// them. A change planned while the live object cannot be asked (it is
    /// not built, or busy: [`crate::graph::LiveAnswer::Unavailable`]) takes
    /// the cheapest of these its class allows (7.3); the live object checks
    /// that boundary when the update is applied, and a refusal raises it.
    /// The default declares none.
    fn live_update_modes(
        &self,
        _specification: &ComponentSpecification,
    ) -> Vec<crate::graph::ComponentUpdateMode> {
        Vec::new()
    }
    /// Validates the data contract of a plan derived from the fingerprints
    /// ([`crate::graph::plan_for_change`]), and on recovery. Every factory
    /// takes a reset with Recreate: the state is erased and the component is
    /// built as a new one is. A rebootstrap needs a factory that rebuilds its
    /// state and stable bindings. This does not authorize resource
    /// replacement or downstream state deletion.
    fn validate_update_plan(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
        plan: crate::graph::ComponentUpdatePlan,
    ) -> anyhow::Result<()> {
        use crate::graph::{ComponentUpdateData, ComponentUpdateMode};
        match plan.data {
            ComponentUpdateData::Preserve => {}
            ComponentUpdateData::Reset => anyhow::ensure!(
                plan.mode == ComponentUpdateMode::Recreate
                    && current.implementation == proposed.implementation,
                "a reset requires Recreate of the same implementation"
            ),
            ComponentUpdateData::Rebootstrap => anyhow::ensure!(
                self.supports_state_reconstruction()
                    && plan.mode == ComponentUpdateMode::Recreate
                    && current.implementation == proposed.implementation
                    && current.descriptor == proposed.descriptor
                    && current.role == proposed.role
                    && current.completion == proposed.completion
                    && current.dependencies == proposed.dependencies,
                "a rebootstrap requires a factory that rebuilds component state, Recreate and stable bindings"
            ),
        }
        Ok(())
    }
    /// Whether construction consumes [`ConstructionContext::input_bindings`].
    /// Only such factories wait for their declared incoming endpoints and
    /// streams before creation, and are reconstructed when those bindings
    /// change. Waiting needs only the declared output port and stream, never
    /// the producer's construction or the pipe, so paired bootstrap cycles
    /// still resolve.
    fn binds_inputs(&self) -> bool {
        false
    }
    /// The kind's four lists of claims ([`drasi_contracts::KindCapabilities`]):
    /// what every instance provides and requires, and what an instance may
    /// provide or require depending on its configuration. Every declaration
    /// of this factory stays within them; tools read them before any
    /// instance exists. The default claims nothing.
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        drasi_contracts::KindCapabilities::default()
    }
    /// Declares the instance this factory would build from `request`, without
    /// building anything: its claims (within [`Self::kind_capabilities`]),
    /// its relational facts and, when the kind computes them, the
    /// fingerprints of its configuration (DrasiLib's fallback otherwise).
    /// It also applies the factory's own rules that its schema cannot
    /// express: an error carrying a [`drasi_contracts::ConfigurationRefusal`]
    /// refuses the configuration at the setting it names, any other error
    /// refuses it as a whole. Pure: no construction, I/O, resources or
    /// inspection of resource objects. Configuration management asks it
    /// before a change that adds or updates the component is committed, and
    /// the graph asks it again at each build; a claim outside the kind's
    /// lists is a defect of the factory. The graph then compares the built
    /// instance's claims and relational facts with this declaration (a
    /// mismatch is a creation failure), checks each slot's requirements
    /// against its bound resources and each bound edge against its peer.
    fn declare(
        &self,
        request: &DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration>;
    /// Additional pure definition validation, after generic schema/dependency checks.
    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()>;
    fn validate_resources(
        &self,
        specification: &ComponentSpecification,
        _declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        _resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate(specification)
    }
    fn validate_scope(
        &self,
        _graph_id: &str,
        specification: &ComponentSpecification,
        declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate_resources(specification, declarations, resources)
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError>;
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

/// The declared incoming bindings of `component` in `snapshot`; an endpoint
/// whose output has no declared stream is the error.
pub(super) fn snapshot_input_bindings(
    snapshot: &super::GraphSnapshot,
    component: &ComponentId,
) -> Result<Vec<InputBinding>, Endpoint> {
    collect_input_bindings(
        component,
        snapshot.edges.iter().map(|edge| &edge.definition),
        |endpoint| {
            snapshot
                .nodes
                .iter()
                .find(|node| node.descriptor.id() == &endpoint.component)
                .and_then(|node| node.output_streams.get(&endpoint.port))
                .cloned()
        },
        |endpoint| {
            snapshot
                .nodes
                .iter()
                .find(|node| node.descriptor.id() == &endpoint.component)
                .is_some_and(|node| is_bootstrap_port(&node.descriptor, &endpoint.port))
        },
    )
}

/// A factory can be constructed before a producer registers its reader.
/// Explicit per-binding intent does not depend on a producer state port.
pub(super) fn snapshot_bootstrap_producers(
    snapshot: &super::GraphSnapshot,
    component: &ComponentId,
) -> Vec<ComponentId> {
    let mut producers: Vec<_> = snapshot
        .edges
        .iter()
        .filter(|edge| {
            &edge.definition.to.component == component
                && (snapshot.is_bootstrap_relationship(&edge.definition)
                    || (!super::state_lane::StateLane::has_seed(snapshot, component)
                        && (edge.policy.initial_state == Some(true)
                            || super::state_lane::StateLane::for_edge(snapshot, edge).is_some())))
        })
        .map(|edge| edge.definition.from.component.clone())
        .collect();
    producers.sort();
    producers.dedup();
    producers
}

/// Whether any declared data edge (not a bootstrap relationship) reaches `component`.
pub(super) fn snapshot_has_data_inputs(
    snapshot: &super::GraphSnapshot,
    component: &ComponentId,
) -> bool {
    snapshot.edges.iter().any(|edge| {
        &edge.definition.to.component == component
            && !snapshot.is_bootstrap_relationship(&edge.definition)
    })
}

/// Bindings for `component`'s declared incoming `edges`, ordered by input port
/// then producer endpoint. Bootstrap relationships are not data inputs and are skipped. `stream` gives a producer output's declared stream;
/// an endpoint without one is returned as the error.
pub(super) fn collect_input_bindings<'a>(
    component: &ComponentId,
    edges: impl IntoIterator<Item = &'a EdgeDefinition>,
    stream: impl Fn(&Endpoint) -> Option<StreamId>,
    is_bootstrap: impl Fn(&Endpoint) -> bool,
) -> Result<Vec<InputBinding>, Endpoint> {
    let mut bindings = Vec::new();
    for edge in edges
        .into_iter()
        .filter(|edge| &edge.to.component == component && !is_bootstrap(&edge.from))
    {
        let stream = stream(&edge.from).ok_or_else(|| edge.from.clone())?;
        bindings.push(InputBinding {
            input_port: edge.to.port.clone(),
            output: OutputEndpoint::new(edge.from.component.clone(), edge.from.port.clone()),
            stream,
        });
    }
    bindings.sort();
    bindings.dedup();
    Ok(bindings)
}

/// What a factory's [`ComponentFactory::declare`] sees of one instance:
/// its specification, its configuration as resolved now with each secret as
/// a placeholder (the JSON pointers in `unresolved`; a declaration may not
/// depend on a secret's value), its declared incoming bindings, and what the
/// resources bound to each slot provide.
#[derive(Debug, Clone, Copy)]
pub struct DeclareContext<'a> {
    /// The component's specification.
    pub specification: &'a ComponentSpecification,
    /// The component's name, when it is known (application components are
    /// looked up by name).
    pub component_name: Option<&'a ComponentName>,
    /// The configuration's values, resolved now; secrets are placeholders,
    /// except when the factory refused one at a build: it is then asked
    /// again with the secrets that build resolved ([`declare_for_build`]).
    pub configuration: &'a BTreeMap<Arc<str>, serde_json::Value>,
    /// The JSON pointers of the secret placeholders in `configuration`.
    pub unresolved: &'a [String],
    /// The component's declared incoming bindings.
    pub inputs: &'a [InputBinding],
    /// For each bound slot, what its resources provide. A slot whose
    /// resources are not known yet is present without claims.
    pub bound: &'a drasi_contracts::BoundClaims,
}

impl DeclareContext<'_> {
    /// Whether the resources bound to `slot` provide `persistence`; `None`
    /// when nothing is bound to it.
    pub fn bound_persistence(&self, slot: &str) -> Option<bool> {
        self.bound.get(slot).map(|claims| {
            claims.iter().any(|claim| {
                claim.capability == drasi_contracts::Capability::Persistence
                    && claim.site == drasi_contracts::Site::Component
            })
        })
    }
}

/// Runtime-only context: resolved values and actual resource instances cannot be
/// obtained by serializing the desired specification.
pub struct ConstructionContext {
    pub instance_id: Arc<str>,
    pub graph_id: Arc<str>,
    pub component_id: ComponentId,
    pub generation: ComponentGeneration,
    pub specification: Arc<ComponentSpecification>,
    component_name: ComponentName,
    configuration: BTreeMap<Arc<str>, serde_json::Value>,
    resources: BTreeMap<ResourceId, ResourceHandle>,
    output_catalogue: crate::graph::OutputCatalogue,
    input_bindings: Vec<InputBinding>,
    bootstrap_producers: Vec<ComponentId>,
    data_inputs: bool,
    replacement: bool,
    observability: crate::observability::RuntimeObservability,
    update_directive: Option<crate::graph::ComponentUpdateDirective>,
}

/// An accepted update of an existing initialized object. This is execution
/// context, not a serializable request or caller-supplied update authorization.
pub struct ComponentUpdateContext {
    /// Stable owner-issued operation ID, retained across retry and process recovery.
    /// Durable effects must recognize retries across process loss, not merely
    /// cache a result on the current object.
    pub operation_id: Arc<str>,
    /// The factory's approved strategy, validated by the configuration owner.
    pub plan: crate::graph::ComponentUpdatePlan,
    /// The creation specification before this accepted update.
    pub current: Arc<ComponentSpecification>,
    /// Resolved target configuration and the object's actual bound resources.
    pub proposed: ConstructionContext,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ComponentUpdateExecution {
    pub(crate) operation_id: Arc<str>,
    pub(crate) plan: crate::graph::ComponentUpdatePlan,
    pub(crate) current: Arc<ComponentSpecification>,
    pub(crate) proposed: Arc<ComponentSpecification>,
    pub(crate) require_confirmation: bool,
}

pub(crate) struct ConstructionBindings {
    /// The component's name when it is constructed.
    pub(crate) name: ComponentName,
    pub(crate) inputs: Vec<InputBinding>,
    pub(crate) bootstrap_producers: Vec<ComponentId>,
    pub(crate) data_inputs: bool,
    pub(crate) replacement: bool,
    pub(crate) update: Option<crate::graph::ComponentUpdateDirective>,
}

impl ConstructionContext {
    /// The component's name when it is constructed. A name can change in
    /// place; the component's identity is [`Self::component_id`].
    pub fn component_name(&self) -> &ComponentName {
        &self.component_name
    }

    /// Whether this construction replaces an existing graph generation with the
    /// same immutable component identity.
    pub fn is_replacement(&self) -> bool {
        self.replacement
    }

    pub fn plugin_metrics(
        &self,
        kind: &str,
    ) -> crate::observability::Result<crate::observability::ScopedMetricEmitter> {
        use crate::observability::TelemetryScope;
        let binding = self.telemetry().plugin_binding(
            TelemetryScope::graph(self.instance_id.clone(), self.graph_id.clone())?.component(
                self.component_id.clone(),
                self.specification.role,
                drasi_contracts::ComponentSemanticKind::for_component(
                    self.specification.role,
                    &self.specification.descriptor,
                ),
            ),
            self.generation.0,
            kind,
            self.component_logging().cloned(),
        )?;
        Ok(binding.metrics())
    }

    pub fn telemetry(&self) -> &crate::observability::GraphTelemetry {
        &self.observability.telemetry
    }

    pub fn component_logging(&self) -> Option<&crate::observability::ComponentLogRuntime> {
        self.observability.logging.as_ref()
    }

    pub fn component_log_binding(&self) -> Option<crate::observability::ComponentLogBinding> {
        self.component_logging()
            .map(|logging| crate::observability::ComponentLogBinding {
                registry: logging.registry(),
                key: crate::observability::ComponentLogKey::new(
                    self.instance_id.as_ref(),
                    crate::graph::ComponentSemanticKind::declared_or_role(
                        self.specification.role,
                        self.specification.descriptor.semantic_kind(),
                    ),
                    self.component_id.clone(),
                ),
            })
    }

    /// The accepted update intent when this object is being reconstructed.
    /// Initial creation has no directive. A directive is not a storage-reset
    /// boolean: the owner validates data-boundary capabilities before issuing it.
    pub fn update_directive(&self) -> Option<&crate::graph::ComponentUpdateDirective> {
        self.update_directive.as_ref()
    }

    /// The component's validated, declared incoming edges. Populated only for
    /// factories reporting [`ComponentFactory::binds_inputs`]; those are held
    /// until every incoming output has a declared stream and are reconstructed
    /// when the bindings change.
    pub fn input_bindings(&self) -> &[InputBinding] {
        &self.input_bindings
    }

    /// Components declared on this component's bootstrap inputs when it was
    /// constructed, such as the provider a source coordinates.
    pub fn bootstrap_producers(&self) -> &[ComponentId] {
        &self.bootstrap_producers
    }

    /// Whether any data edge reached this component when it was constructed.
    /// A component without one may have its inputs connected later.
    pub fn has_data_inputs(&self) -> bool {
        self.data_inputs
    }

    /// Read-only access to this graph's actual output providers. The view holds
    /// no graph control authority and is available during factory construction.
    pub fn output_catalogue(&self) -> &crate::graph::OutputCatalogue {
        &self.output_catalogue
    }

    pub fn configuration(&self) -> &BTreeMap<Arc<str>, serde_json::Value> {
        &self.configuration
    }

    /// What the resources bound to each slot of this specification provide
    /// ([`bound_claims`]).
    pub fn bound_claims(&self) -> drasi_contracts::BoundClaims {
        bound_claims(&self.specification, &self.resources)
    }

    /// Asks `factory` to declare this instance ([`declare_for_build`]),
    /// with this build's resolved values, its input bindings and what its
    /// bound resources provide.
    pub fn declare(
        &self,
        factory: &dyn ComponentFactory,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        declare_for_build(
            factory,
            &self.specification,
            Some(self.component_name()),
            &self.configuration,
            &self.input_bindings,
            &self.bound_claims(),
        )
    }

    pub(crate) fn resource_handles(&self, dependency: &str) -> GraphResult<Vec<ResourceHandle>> {
        let ids = self
            .specification
            .dependencies
            .get(dependency)
            .ok_or_else(|| {
                GraphError::topology(format!("undeclared construction dependency {dependency}"))
            })?;
        ids.iter()
            .map(|id| {
                self.resources
                    .get(id)
                    .cloned()
                    .ok_or_else(|| GraphError::topology(format!("resource {id} is not realized")))
            })
            .collect()
    }

    pub fn resources<T: Any + Send + Sync>(&self, dependency: &str) -> GraphResult<Vec<Arc<T>>> {
        let ids = self
            .specification
            .dependencies
            .get(dependency)
            .ok_or_else(|| {
                GraphError::topology(format!("undeclared construction dependency {dependency}"))
            })?;
        ids.iter()
            .map(|id| {
                self.resources
                    .get(id)
                    .ok_or_else(|| GraphError::topology(format!("resource {id} is not realized")))?
                    .get()
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn resolve(
        instance_id: Arc<str>,
        graph_id: Arc<str>,
        generation: ComponentGeneration,
        specification: Arc<ComponentSpecification>,
        resources: BTreeMap<ResourceId, ResourceHandle>,
        schema: &ConfigurationSchema,
        output_catalogue: crate::graph::OutputCatalogue,
        bindings: ConstructionBindings,
        observability: crate::observability::RuntimeObservability,
    ) -> Result<Self, ComponentCreationError> {
        let configuration = schema
            .resolve_values(&specification.configuration, &resources)
            .await?;
        Ok(Self {
            instance_id,
            graph_id,
            component_id: specification.descriptor.id().clone(),
            generation,
            specification,
            component_name: bindings.name,
            configuration,
            resources,
            output_catalogue,
            observability,
            input_bindings: bindings.inputs,
            bootstrap_producers: bindings.bootstrap_producers,
            data_inputs: bindings.data_inputs,
            replacement: bindings.replacement,
            update_directive: bindings.update,
        })
    }
}

pub(super) fn validate_specification(
    graph_id: &str,
    spec: &ComponentSpecification,
    factory: &dyn ComponentFactory,
    declarations: &BTreeMap<ResourceId, ResourceSpecification>,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    spec.implementation.validate()?;
    if (spec.role == ComponentRole::Reaction) != spec.completion.is_some() {
        return Err(super::topology(
            "only reaction specifications declare a required completion boundary",
        ));
    }
    let descriptor = factory.descriptor();
    if descriptor.implementation != spec.implementation
        || descriptor.role != spec.role
        || descriptor.configuration_version != spec.configuration_version
        || spec.configuration_version == 0
    {
        return Err(super::topology(
            "factory implementation, role, plugin, or configuration version mismatch",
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
    if let Some(catalogue) = factory.port_formats() {
        let overrides = match spec.configuration.get(PORT_FORMATS_KEY) {
            None => None,
            Some(ConfigurationValue::Literal(value)) => Some(value),
            Some(_) => {
                return Err(super::topology(
                    "port format overrides must be literal configuration",
                ));
            }
        };
        catalogue
            .validate_ports(spec.descriptor.ports(), overrides)
            .map_err(|error| GraphError::topology_cause("invalid port formats", error))?;
    }
    factory
        .primary_ports()
        .validate(spec.descriptor.ports())
        .map_err(|error| GraphError::topology_cause("invalid primary port", error))?;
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
        return Err(super::topology("undeclared factory dependency slot"));
    }
    let declared = spec
        .dependencies
        .values()
        .flatten()
        .chain(spec.configuration.values().filter_map(|value| match value {
            ConfigurationValue::Reference { resource, .. } => Some(resource),
            _ => None,
        }))
        .all(|id| declarations.contains_key(id));
    let validation = if declared {
        factory.validate_scope(graph_id, spec, declarations, resources)
    } else {
        factory.validate(spec)
    };
    validation.map_err(|error| {
        if let Some(GraphError::Reported { cause }) = error.downcast_ref::<GraphError>() {
            return GraphError::Reported {
                cause: cause.clone(),
            };
        }
        GraphError::topology_cause("invalid component definition", error)
    })
}

/// Whether `port` is one of `descriptor`'s bootstrap ports.
pub(super) fn is_bootstrap_port(
    descriptor: &crate::graph::ComponentDescriptor,
    port: &crate::graph::PortId,
) -> bool {
    descriptor.ports().iter().any(|candidate| {
        candidate.id() == port && candidate.kind() == crate::graph::PortKind::Bootstrap
    })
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

/// Checks the invariant that bounds `declared`'s claims by `factory`'s kind
/// lists ([`drasi_contracts::KindCapabilities::admits`]), at the sites of
/// `specification`'s descriptor and the factory's slots.
///
/// # Errors
///
/// Returns the defect, naming the kind, the site and the capability.
/// Check point 2 at each build of a component (5.5): its declaration, made
/// with this build's values, is matched against what this process provides
/// in the component's scope. Configuration management installs it; a
/// mismatch fails the creation of that component, and the rest proceed.
pub(crate) trait CreationCheck: Send + Sync {
    /// Matches `declared`, the declaration of `component` for this build.
    ///
    /// # Errors
    ///
    /// Returns the unmet requirements, each naming its rule.
    fn check(
        &self,
        component: &ComponentId,
        declared: &drasi_contracts::InstanceDeclaration,
    ) -> anyhow::Result<()>;
}

/// Where the creation check is installed; shared by the runtime and its
/// graph so that configuration management can install it after the graph is
/// built.
pub(crate) type CreationCheckSlot = Arc<std::sync::RwLock<Option<Arc<dyn CreationCheck>>>>;

pub(crate) fn kind_admits(
    factory: &dyn ComponentFactory,
    specification: &ComponentSpecification,
    declared: &drasi_contracts::InstanceDeclaration,
) -> anyhow::Result<()> {
    let sites = drasi_contracts::KindSites::of(&specification.descriptor).with_slots(
        factory
            .descriptor()
            .dependencies
            .keys()
            .map(|slot| slot.to_string()),
    );
    factory
        .kind_capabilities()
        .admits(&declared.claims(), &sites)
        .map_err(|defect| {
            anyhow::anyhow!(
                "kind {} declares a claim outside its lists: {defect}",
                factory.descriptor().implementation.name
            )
        })
}

/// What the resources bound to each slot of a specification provide: for
/// each slot, the claims every bound resource makes (a slot bound to
/// resources that are not constructed yet is present without claims).
pub(crate) fn bound_claims(
    specification: &ComponentSpecification,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> drasi_contracts::BoundClaims {
    specification
        .dependencies
        .iter()
        .map(|(name, ids)| {
            let mut handles = ids.iter().filter_map(|id| resources.get(id));
            let claims = match handles.next() {
                Some(first) => {
                    let mut claims = first.claims().to_vec();
                    for handle in handles {
                        claims.retain(|claim| handle.claims().contains(claim));
                    }
                    claims
                }
                None => Vec::new(),
            };
            (name.to_string(), claims)
        })
        .collect()
}

/// Asks `factory` to declare the instance `specification` describes, for a
/// build with the values `resolved`: its secrets are placeholders, so the
/// declaration and its fingerprints cannot depend on a secret's value. As
/// at configuration, a refusal of a placeholder is not the plugin's rule
/// about that secret: the factory is then asked again with the secret this
/// build resolved (still listed as unresolved), so its rule judges the
/// secret and never the reference's name.
pub(crate) fn declare_for_build(
    factory: &dyn ComponentFactory,
    specification: &ComponentSpecification,
    component_name: Option<&ComponentName>,
    resolved: &BTreeMap<Arc<str>, serde_json::Value>,
    inputs: &[InputBinding],
    bound: &drasi_contracts::BoundClaims,
) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
    let mut unresolved = Vec::new();
    let placeholders = secret_placeholders(&specification.configuration, resolved, &mut unresolved);
    let declare = |configuration| {
        factory.declare(&DeclareContext {
            specification,
            component_name,
            configuration,
            unresolved: &unresolved,
            inputs,
            bound,
        })
    };
    match declare(&placeholders) {
        Err(error)
            if drasi_contracts::ConfigurationRefusal::of(&error)
                .is_some_and(|refusal| refused_at_placeholder(refusal, &unresolved)) =>
        {
            declare(resolved)
        }
        declared => declared,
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
