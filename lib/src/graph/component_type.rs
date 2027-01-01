// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component type of the component contract (`drasi_contracts::contract`) in the graph:
//! what the registry of kinds holds, and what the compiler of a definition, the planner of
//! a change and the engine ask.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use drasi_contracts::{
    contract::{
        self,
        graph_side::{self, ReadInPort, ReadOutPort, ReadPorts, SetOutPort},
        ComponentObject, ComponentType, Identity, InstanceId, Need, Ports,
    },
    ConfigurationConstraint, BOOTSTRAP_INPUT_PORT, BOOTSTRAP_OUTPUT_PORT,
};
use serde_json::{Map, Value};

use crate::{
    application::Builds,
    definition::{for_check, DefinitionError, DefinitionIssue, MEMORY_STORE},
};

use super::component_stores::{made_with::Configured, ComponentStore};
use super::engine::configuration_settings;
use super::{
    ComponentCreationError, ComponentDescriptor, ComponentId, ComponentName, ComponentRole,
    ComponentSpecification, ConfigurationField, ConfigurationSchema, ConfigurationType,
    ConfigurationValue, DependencyWait, GraphChangeCodec, GraphError, ImplementationIdentity,
    LifecycleError, PipeRequirements, PortDescriptor, PortDirection, PortId, PortKind,
    QueryStateStoreResource, ReactionCompletion, ResourceHandle, ResourceId, ResourcePurpose,
    ResourceRequirement,
};

/// The slot of the store that `stateStore` names. The compiler of a definition binds
/// a slot by its name.
const STORE: &str = "state";
/// The kind of the Continuous Query. The contract has no other mark for one.
pub(crate) const CONTINUOUS_QUERY: &str = "drasi.continuous-model/query";
/// The slot of the identity provider that `identity` names.
const IDENTITY: &str = "identity";

/// What is the same for each component of a type.
#[derive(Debug, Clone)]
pub(crate) struct TypeDescriptor {
    pub(crate) implementation: ImplementationIdentity,
    pub(crate) role: ComponentRole,
    pub(crate) configuration_version: u32,
    /// The settings, as a stored configuration holds them.
    pub(crate) configuration: ConfigurationSchema,
    /// The slots that a component of the type can have.
    pub(crate) dependencies: BTreeMap<Arc<str>, ResourceRequirement>,
}

/// A planned change of a component, for its type to judge ([`TypeDescription::loss_of`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlannedChange<'a> {
    pub(crate) instance_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) old: &'a ComponentSpecification,
    pub(crate) new: &'a ComponentSpecification,
    pub(crate) inputs_changed: bool,
}

/// What an object is built from.
pub(crate) struct ToBuild {
    pub(crate) instance_id: Arc<str>,
    /// The name of the component now. Its identity is in the specification.
    pub(crate) name: ComponentName,
    pub(crate) specification: Arc<ComponentSpecification>,
    /// The settings with the value of each reference.
    pub(crate) settings: BTreeMap<Arc<str>, Value>,
    /// What stands behind the handles of the component.
    pub(crate) graph_side: Option<Arc<dyn graph_side::GraphSide>>,
}

/// The store that `stateStore` names.
pub(crate) fn store_of(specification: &ComponentSpecification) -> Option<&ResourceId> {
    in_slot(specification, STORE)
}

/// What a cause says of the store of a component with this entry.
pub(crate) fn names_its_store(specification: &ComponentSpecification) -> String {
    match store_of(specification) {
        Some(id) => format!("the store `{}` of the component", declared_name(id)),
        None => "the store of the component".to_owned(),
    }
}

/// Opens the store of a component for its object: the one that `stateStore` names, or
/// one in memory. A build opens nothing, because an object can be built beside the one
/// that has the store open (rule 40). Every object gets its store here, and with it only data
/// that the component has made with this configuration. Says false when the data that was
/// there was emptied for that ([`ComponentStore::open`]).
///
/// # Errors
///
/// Returns an error for a resource that is absent or no store, and the error of the store.
pub(crate) async fn open_store(
    component_store: &ComponentStore,
    configured: &Configured,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<bool, ComponentCreationError> {
    let mut store = None;
    if let Some(id) = store_of(&configured.entry) {
        let given = resources.get(id).ok_or_else(|| {
            let absent = GraphError::topology(format!("resource {id} is not realized"));
            ComponentCreationError::terminal(absent)
        })?;
        let given = given.get::<QueryStateStoreResource>().map_err(|error| {
            ComponentCreationError::terminal(anyhow::Error::from(error).context(format!("{id}")))
        })?;
        store = Some(given.0.clone());
    }
    let opened = component_store.open(store, configured).await;
    opened.map_err(|error| {
        let its = names_its_store(&configured.entry);
        ComponentCreationError::retryable(
            anyhow::Error::from(error).context(format!("{its} did not open")),
        )
    })
}

/// The store of a component has this configuration before the object of the component gets
/// its new settings, or starts ([`ComponentStore::follows`]).
///
/// # Errors
///
/// Returns the error of the store.
pub(crate) async fn tell_store(
    component_store: &ComponentStore,
    configured: &Configured,
    is_decided: bool,
) -> Result<bool, ComponentCreationError> {
    let told = component_store.follows(configured, is_decided).await;
    told.map_err(|error| {
        let its = names_its_store(&configured.entry);
        ComponentCreationError::retryable(
            anyhow::Error::from(error).context(format!("{its} takes no record")),
        )
    })
}

/// What a graph has for its components.
#[derive(Clone, Copy)]
pub(crate) struct Given<'a> {
    pub(crate) resources: &'a BTreeMap<ResourceId, ResourceHandle>,
    /// The store that has the log of a logged graph, and the data of every component.
    pub(crate) log: Option<&'a ResourceId>,
}

/// A component type, as the compiler of a definition, the planner of a change and the
/// engine ask it. It says everything itself: nothing in the graph knows a kind.
#[async_trait]
pub(crate) trait TypeDescription: Send + Sync {
    fn descriptor(&self) -> &TypeDescriptor;

    /// The JSON schema of the settings, with no reference in it.
    fn settings_schema(&self) -> &Value;

    /// The component with these settings, to which the definition gives inputs for IN ports
    /// with these names. A reference in the settings stays a reference. The caller adds
    /// the resources.
    ///
    /// # Errors
    ///
    /// Returns an error that names each setting that does not fit.
    fn specification(
        &self,
        id: ComponentId,
        settings: ConfigurationValue,
        in_ports: &[&str],
    ) -> Result<ComponentSpecification>;

    /// The ports of the component, with what its definition says of their schemas.
    ///
    /// # Errors
    ///
    /// Returns an error that names each setting that does not fit.
    fn ports(&self, specification: &ComponentSpecification) -> Result<Ports>;

    /// Whether these settings, with the value of each reference, fit the type.
    ///
    /// # Errors
    ///
    /// Returns an error that names each setting that does not fit.
    fn check_settings(&self, settings: &BTreeMap<Arc<str>, Value>) -> Result<()>;

    /// Whether the component has an IN port for each input of the definition, with the name
    /// of the producer when the input gives no `toPort`.
    fn names_ports_after_inputs(&self, specification: &ComponentSpecification) -> bool;

    /// Whether the component uses the slot, which its type has for all of its components.
    fn uses_slot(&self, specification: &ComponentSpecification, slot: &str) -> bool;

    /// What the component cannot be built without and the definition or a resource that is
    /// there does not give. A resource that is absent is not in it.
    fn unmet_needs(
        &self,
        component: &ComponentName,
        specification: &ComponentSpecification,
        given: Given<'_>,
    ) -> Vec<DependencyWait>;

    /// Whether the program supplied the one object of this type and it is gone, so that no
    /// build can ever give one again.
    fn has_no_object(&self) -> bool {
        false
    }

    /// What a change of the settings or the inputs of a component loses (G6).
    ///
    /// # Errors
    ///
    /// Returns why the component refuses the change.
    fn loss_of(&self, change: &PlannedChange<'_>) -> Result<contract::Loss>;

    /// Builds an object. It opens nothing ([`open_store`] does) and starts no work, and it
    /// can be cancelled at each await.
    ///
    /// # Errors
    ///
    /// Returns an error that says if another try can help.
    async fn build(&self, to_build: ToBuild) -> Result<ComponentObject, ComponentCreationError>;
}

/// The description of every type that implements [`contract::Component`].
pub(crate) struct ContractType {
    component: ComponentType,
    descriptor: TypeDescriptor,
    /// The schema of the settings, with no reference in it.
    settings_schema: Value,
    /// What builds the objects in the place of the type, when the program does.
    code: Option<Arc<dyn Builds>>,
}

impl ContractType {
    /// # Errors
    ///
    /// Returns an error for the kind of a resource, and for settings whose
    /// schema does not compile.
    pub(crate) fn new(component: ComponentType, code: Option<Arc<dyn Builds>>) -> Result<Self> {
        let kind = component.kind();
        let role = kind
            .role()
            .component()
            .with_context(|| format!("a {} is no component of a graph", kind.role().words()))?;
        let settings_schema = inline(component.settings_schema());
        Ok(Self {
            descriptor: TypeDescriptor {
                implementation: ImplementationIdentity::try_new(kind.as_str(), "1")?,
                role,
                configuration_version: 1,
                configuration: configuration_schema(&settings_schema)?,
                dependencies: slots(),
            },
            component,
            settings_schema,
            code,
        })
    }

    /// The type as another version of its kind.
    ///
    /// # Errors
    ///
    /// Returns an error for a version that is empty or has white space.
    pub(crate) fn with_version(mut self, version: &str) -> Result<Self> {
        let kind = self.component.kind().as_str();
        self.descriptor.implementation = ImplementationIdentity::try_new(kind, version)?;
        Ok(self)
    }

    /// The ports for these settings.
    ///
    /// # Errors
    ///
    /// Returns an error that names each setting that does not fit.
    fn ports_with(&self, settings: &Value) -> Result<Ports> {
        let ports = self.component.ports(settings);
        ports.map_err(|error| settings_error(&error))
    }

    /// The settings with each value that can be known before a build: a reference to
    /// the environment has its value of now, or a value that fits the setting when it has
    /// none, and one to a secret stays as it is written, because the component sees a
    /// stand-in there.
    fn known_settings(&self, settings: &BTreeMap<Arc<str>, ConfigurationValue>) -> Value {
        object(&for_check(settings, &self.descriptor.configuration).values)
    }

    fn ports_of(&self, specification: &ComponentSpecification) -> Result<Ports> {
        self.ports_with(&self.known_settings(&specification.configuration))
    }
}

/// A component can have a store and an identity provider. Which of them one component
/// uses, its ports say ([`TypeDescription::uses_slot`]).
fn slots() -> BTreeMap<Arc<str>, ResourceRequirement> {
    let one = |purpose| ResourceRequirement {
        purpose,
        minimum: 0,
        maximum: Some(1),
        concrete_type: None,
    };
    BTreeMap::from([
        (Arc::from(STORE), one(ResourcePurpose::StateStore)),
        (Arc::from(IDENTITY), one(ResourcePurpose::Identity)),
    ])
}

/// The ports whose transforms are other ones after the change (G6).
fn transforms_changed(change: &PlannedChange<'_>) -> Vec<String> {
    let of = |specification: &ComponentSpecification| {
        let transforms = specification.descriptor.flow().transforms.iter();
        transforms
            .map(|(port, transforms)| (port.to_string(), transforms.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let (old, new) = (of(change.old), of(change.new));
    let ports: BTreeSet<_> = old.keys().chain(new.keys()).collect();
    let other = ports
        .into_iter()
        .filter(|port| old.get(*port) != new.get(*port));
    other.cloned().collect()
}

/// The one resource of a slot, when the definition gives one.
fn in_slot<'a>(specification: &'a ComponentSpecification, slot: &str) -> Option<&'a ResourceId> {
    specification.dependencies.get(slot)?.first()
}

/// The name that a provider or a store has in the definition.
pub(super) fn declared_name(resource: &ResourceId) -> &str {
    let id = resource.as_str();
    id.split_once('/').map_or(id, |(_, name)| name)
}

#[async_trait]
impl TypeDescription for ContractType {
    fn descriptor(&self) -> &TypeDescriptor {
        &self.descriptor
    }

    fn settings_schema(&self) -> &Value {
        &self.settings_schema
    }

    fn specification(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
        names: &[&str],
    ) -> Result<ComponentSpecification> {
        let known = match &configuration {
            ConfigurationValue::Object(settings) => self.known_settings(settings),
            literal => literal.literal().unwrap_or_default(),
        };
        // The type names everything that is wrong, each with its place. The schema
        // also refuses what the type cannot see, a secret that is written out.
        let settings = match configuration_settings(&self.descriptor.configuration, configuration) {
            Ok(settings) => settings,
            Err(place) => {
                return Err(match self.component.ports(&known) {
                    Ok(_) => place,
                    Err(why) if why.faults().is_empty() => {
                        anyhow::anyhow!("{why}").context(format!("{place:#}"))
                    }
                    Err(why) => settings_error(&why),
                });
            }
        };
        let ports = self.ports_with(&known)?;
        // The input of a component that names its ports itself can say no port, and then
        // the compiler gives it the one port. So only the inputs of the other are names.
        let inputs = if ports.has_inputs_of_definition() {
            let inputs = ports.in_ports_for(names);
            inputs.map_err(|error| settings_error(&error))?
        } else {
            ports.in_ports().to_vec()
        };
        let data = GraphChangeCodec::schema().descriptor().clone();
        let port = |name: &str, direction| {
            Ok(PortDescriptor::new(
                PortId::try_new(name)?,
                direction,
                data.clone(),
                PipeRequirements::default(),
            ))
        };
        let inputs = inputs
            .iter()
            .map(|input| port(input.name(), PortDirection::Input));
        let outputs = ports.out_ports().iter();
        let outputs = outputs.map(|output| port(output.name(), PortDirection::Output));
        let mut ports: Vec<_> = inputs.chain(outputs).collect::<Result<_>>()?;
        // A component names its bootstrap provider in the same way as an input (K2), so
        // the graph has a port at both ends. Neither of the two components knows it.
        let provider = match self.descriptor.role {
            ComponentRole::BootstrapProvider => {
                Some((BOOTSTRAP_OUTPUT_PORT, PortDirection::Output))
            }
            ComponentRole::ContinuousModel | ComponentRole::Reaction => {
                Some((BOOTSTRAP_INPUT_PORT, PortDirection::Input))
            }
            _ => None,
        };
        if let Some((name, direction)) = provider {
            let mut name = name.to_owned();
            while ports.iter().any(|port| port.id().as_str() == name) {
                name.push('_');
            }
            ports.push(port(&name, direction)?.with_kind(PortKind::Bootstrap));
        }
        let mut descriptor = ComponentDescriptor::try_new(id, ports)?;
        if &*self.descriptor.implementation.name == CONTINUOUS_QUERY {
            descriptor = descriptor.with_continuous_query();
        }
        Ok(ComponentSpecification {
            descriptor,
            role: self.descriptor.role,
            completion: (self.descriptor.role == ComponentRole::Reaction)
                .then_some(ReactionCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration: settings,
            dependencies: BTreeMap::new(),
        })
    }

    fn ports(&self, specification: &ComponentSpecification) -> Result<Ports> {
        let mut ports = self.ports_of(specification)?;
        // C3: what the definition says of an OUT port takes the place of the code.
        let flow = specification.descriptor.flow();
        let outs = ports.out_ports().iter().map(|port| port.name().to_owned());
        for name in outs.collect::<Vec<_>>() {
            let written = flow.schemas.iter().find(|(port, _)| port.as_str() == name);
            let mut transformed = flow.transforms.keys();
            if let Some((_, schema)) = written {
                let schemas = contract::Schemas::from(schema.clone());
                ports.output(&name).set_schemas(schemas);
            } else if transformed.any(|port| port.as_str() == name) {
                ports.output(&name).forget_schemas();
            }
        }
        Ok(ports)
    }

    fn check_settings(&self, settings: &BTreeMap<Arc<str>, Value>) -> Result<()> {
        self.ports_with(&object(settings)).map(drop)
    }

    fn names_ports_after_inputs(&self, specification: &ComponentSpecification) -> bool {
        let ports = self.ports_of(specification);
        ports.is_ok_and(|ports| ports.has_inputs_of_definition())
    }

    fn uses_slot(&self, specification: &ComponentSpecification, slot: &str) -> bool {
        let needs: &[Need] = match slot {
            STORE => &[Need::StateStore, Need::IndexStore, Need::Archive],
            _ => &[Need::Identity],
        };
        self.ports_of(specification).is_ok_and(|ports| {
            let mut asked = ports.needed().iter().chain(ports.accepted());
            asked.any(|need| needs.contains(need))
        })
    }

    fn unmet_needs(
        &self,
        component: &ComponentName,
        specification: &ComponentSpecification,
        given: Given<'_>,
    ) -> Vec<DependencyWait> {
        let checked = for_check(&specification.configuration, &self.descriptor.configuration);
        let without_value = checked.missing.iter().map(|value| DependencyWait::Need {
            key: format!("config.{}", value.place).into(),
            part: None,
            lacks: None,
            reason: format!("`{}` has no value, because {}", value.expression, value.why),
        });
        let own = in_slot(specification, STORE);
        let store = given.log.or(own);
        let name = store.map(declared_name).unwrap_or_default();
        let is_logged = given.log.is_some();
        let given = store.and_then(|id| given.resources.get(id));
        let given = given.and_then(|handle| handle.get::<QueryStateStoreResource>().ok());
        let of_store = |name: &str, lacks: Need, reason: String| DependencyWait::Need {
            key: if is_logged { "graph" } else { "stateStore" }.into(),
            part: Some(format!("store `{name}`")),
            lacks: Some(lacks),
            reason,
        };
        // The need of the graph, and so of each of its components (T2, D2).
        let log = given
            .as_ref()
            .filter(|given| is_logged && given.0.graph_log_store().is_none());
        let log = log.map(|_| {
            let reason = format!("the graph is a logged one, and store `{name}` cannot keep a log");
            of_store(name, Need::StateStore, reason)
        });
        let cannot_keep_a_log = log.is_some();
        let without_value = without_value.chain(log);
        let Ok(ports) = self.ports_with(&object(&checked.values)) else {
            // The build says it.
            return without_value.collect();
        };
        let waits = ports.needed().iter().filter_map(|need| match (need, &given) {
            (Need::Identity, _) => in_slot(specification, IDENTITY).is_none().then(|| {
                DependencyWait::Need {
                    key: "identity".into(),
                    part: None,
                    lacks: Some(*need),
                    reason: "it needs an identity provider, and the definition names none".into(),
                }
            }),
            // The log has the state and the indexes of every component (M1, L1). What a store
            // survives is its own word.
            (Need::StateStore | Need::IndexStore, _) if is_logged => None,
            (Need::Archive, Some(_)) if cannot_keep_a_log => None,
            (Need::Archive, Some(given)) if is_logged && !given.0.has_archive() => Some(of_store(
                name,
                *need,
                format!("it needs the earlier versions of the elements, and store `{name}`, which has the log of the graph, keeps no archive"),
            )),
            (Need::StateStore, None) if store.is_none() => Some(of_store(
                MEMORY_STORE,
                *need,
                format!("it needs a store on disk, and its store `{MEMORY_STORE}` is in memory"),
            )),
            (Need::StateStore, Some(given)) if given.0.durability().is_volatile() => {
                let reason = format!("it needs a store on disk, and store `{name}` is in memory");
                Some(of_store(name, *need, reason))
            }
            // For a time, until slice 5c: the state of a component on disk, in one
            // transaction with its indexes (see `component_stores.rs`).
            (Need::StateStore, Some(_)) => Some(of_store(
                name,
                *need,
                format!("it needs its state on disk, and the graph cannot keep that in store `{name}` yet"),
            )),
            (Need::Archive, Some(given)) if !given.0.has_archive() => Some(of_store(
                name,
                *need,
                format!("it needs the earlier versions of the elements, and store `{name}` keeps no archive"),
            )),
            // In memory without a store, and a store that is absent is waited for.
            _ => None,
        });
        let code = self.code.iter();
        let functions = code.filter(|code| code.waits_for_function(component.as_str()));
        without_value
            .chain(waits)
            .chain(functions.map(|_| DependencyWait::Function))
            .collect()
    }

    fn has_no_object(&self) -> bool {
        self.code.as_ref().is_some_and(|code| code.has_no_object())
    }

    fn loss_of(&self, change: &PlannedChange<'_>) -> Result<contract::Loss> {
        let loss = self.component.loss_of(&contract::Planned {
            instance_id: &InstanceId::new(change.instance_id),
            name: change.name,
            old: &self.known_settings(&change.old.configuration),
            new: &self.known_settings(&change.new.configuration),
            inputs_changed: change.inputs_changed,
            transforms_changed: transforms_changed(change),
        });
        loss.map_err(|error| settings_error(&error))
    }

    async fn build(&self, to_build: ToBuild) -> Result<ComponentObject, ComponentCreationError> {
        let Some(side) = to_build.graph_side else {
            return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                "the graph has no data flow for the component"
            )));
        };
        let specification = &to_build.specification;
        let component_id = specification.descriptor.id();
        let identity = in_slot(specification, IDENTITY).map(|id| Identity {
            name: declared_name(id).to_owned(),
        });
        let build = graph_side::build(
            component_id.clone(),
            InstanceId::new(to_build.instance_id.clone()),
            to_build.name.as_str(),
            identity,
            side.clone(),
        );
        let settings = object(&to_build.settings);
        let built = match &self.code {
            Some(code) => code.build(&settings, &build, graph_side::state_view(side)),
            None => self.component.build(&settings, &build),
        };
        let error = match built {
            Ok(object) => return Ok(object),
            Err(error) => error,
        };
        let cause = anyhow::anyhow!("{error}");
        Err(if error.is_retryable() {
            ComponentCreationError::retryable(cause)
        } else {
            ComponentCreationError::terminal(cause)
        })
    }
}

/// The error of a hook, with its answer to whether trying again can help.
pub(super) fn hook_error(error: contract::Error) -> anyhow::Error {
    let cause = anyhow::anyhow!("{error}");
    if error.is_retryable() {
        LifecycleError::retryable(cause).into()
    } else {
        LifecycleError::terminal(cause).into()
    }
}

fn object(settings: &BTreeMap<Arc<str>, Value>) -> Value {
    let settings = settings.iter();
    Value::Object(
        settings
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect(),
    )
}

/// The error of the contract with each of its faults, at its place in the entry of
/// the component. The compiler of a definition puts the place of the entry before
/// it.
fn settings_error(error: &contract::Error) -> anyhow::Error {
    let faults = error.faults().iter();
    let issues: Vec<_> = faults
        .map(|fault| DefinitionIssue::new(fault.place(), fault.reason()))
        .collect();
    if issues.is_empty() {
        anyhow::anyhow!("{error}")
    } else {
        DefinitionError { issues }.into()
    }
}

/// The schema of the settings in the graph's form: a field for each setting,
/// with the schema of the setting as its constraint.
fn configuration_schema(schema: &Value) -> Result<ConfigurationSchema> {
    let required = schema.get("required").and_then(Value::as_array);
    let is_required =
        |name: &str| required.is_some_and(|names| names.iter().any(|each| each == name));
    let mut fields = BTreeMap::new();
    let properties = schema.get("properties").and_then(Value::as_object);
    for (name, property) in properties.into_iter().flatten() {
        let constraint = ConfigurationConstraint::try_new(property.clone())
            .with_context(|| format!("the schema of the setting `{name}`"))?;
        let position = constraint.position();
        // A setting that can be null, or of several types, has its types in
        // the constraint only.
        let one_type = position.json_type();
        let value_type = match one_type.filter(|_| !constraint.accepts(&Value::Null)) {
            Some("boolean") => ConfigurationType::Boolean,
            Some("integer") => ConfigurationType::Integer,
            Some("string") => ConfigurationType::String,
            Some("object") => ConfigurationType::Object,
            Some("array") => ConfigurationType::Array,
            _ => ConfigurationType::Json,
        };
        let secret = position.is_secret();
        fields.insert(
            Arc::from(name.as_str()),
            ConfigurationField {
                value_type,
                required: is_required(name),
                secret,
                constraint: Some(constraint),
            },
        );
    }
    Ok(ConfigurationSchema {
        fields,
        allow_additional: false,
    })
}

/// Puts each definition of the schema in the place of its references: a
/// constraint of the graph, and a branch of the schema of a graph definition,
/// has none. A type that holds itself takes any value where it begins again, and
/// the settings still check that value when they are read.
fn inline(mut schema: Value) -> Value {
    fn put(schema: &mut Value, definitions: &Map<String, Value>, open: &mut Vec<String>) {
        match schema {
            Value::Object(members) => {
                let name = members
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|reference| reference.strip_prefix("#/definitions/"))
                    .map(str::to_owned);
                let Some(name) = name else {
                    members
                        .values_mut()
                        .for_each(|member| put(member, definitions, open));
                    return;
                };
                *schema = match definitions.get(&name) {
                    Some(definition) if !open.contains(&name) => {
                        let mut definition = definition.clone();
                        open.push(name);
                        put(&mut definition, definitions, open);
                        open.pop();
                        definition
                    }
                    _ => Value::Object(Map::new()),
                };
            }
            Value::Array(items) => items
                .iter_mut()
                .for_each(|item| put(item, definitions, open)),
            _ => {}
        }
    }
    let definitions = schema
        .as_object_mut()
        .and_then(|members| members.remove("definitions"));
    if let Some(Value::Object(definitions)) = definitions {
        put(&mut schema, &definitions, &mut Vec::new());
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A graph constraint takes no reference, so each definition stands where
    /// it is used, and a type that holds itself ends there.
    #[test]
    fn a_schema_with_definitions_becomes_one_without() {
        let schema = inline(json!({
            "properties": {
                "tree": { "allOf": [{ "$ref": "#/definitions/Tree" }] },
                "$ref": { "type": "string" },
            },
            "definitions": {
                "Tree": {
                    "type": "object",
                    "properties": {
                        "leaf": { "$ref": "#/definitions/Leaf" },
                        "more": { "type": "array", "items": { "$ref": "#/definitions/Tree" } },
                    },
                },
                "Leaf": { "type": "integer" },
            },
        }));
        assert_eq!(
            schema["properties"]["tree"],
            json!({ "allOf": [{
                "type": "object",
                "properties": {
                    "leaf": { "type": "integer" },
                    "more": { "type": "array", "items": {} },
                },
            }] })
        );
        assert!(schema.get("definitions").is_none());
    }
}
