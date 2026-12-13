// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Application components declared in a graph definition (`kind:
//! application`, 3.12) and the constructors the program supplies for them.
//!
//! A definition stores an application component as a component of one of
//! DrasiLib's own application kinds, which records its output streams. That
//! form needs no object, so a durable store keeps it, and it does not name
//! the component: whenever the graph creates the component, the kind's
//! factory calls the constructor the program supplies under the component's
//! current name, with what DrasiLib assigned and bound. A rename therefore
//! changes nothing stored but the name, and the next creation uses the
//! constructor of the new name.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use drasi_contracts::sync::RwLockExt;
use serde_json::Value;

use crate::graph::{
    ComponentCreationError, ComponentDescriptor, ComponentFactory, ComponentId, ComponentName,
    ComponentRole, ComponentSpecification, ComponentUpdateData, ComponentUpdateMode,
    ComponentUpdatePlan, ConfigurationField, ConfigurationSchema, ConfigurationType,
    ConstructedComponent, ConstructionContext, FactoryDescriptor, ImplementationIdentity, PortId,
    QosChannel, ResourceHandle, ResourceRequirement, ResourceRole, SourceAdmission, StreamId,
};

/// The factory kinds of application components, by role.
const KINDS: [(ComponentRole, &str); 5] = [
    (ComponentRole::Source, "drasi.lib/application-source"),
    (
        ComponentRole::Transformer,
        "drasi.lib/application-transformer",
    ),
    (ComponentRole::Reaction, "drasi.lib/application-reaction"),
    (
        ComponentRole::BootstrapProvider,
        "drasi.lib/application-bootstrap-provider",
    ),
    (ComponentRole::Service, "drasi.lib/application-service"),
];
const VERSION: &str = "1";
/// The configuration field that maps each output port to its stream.
pub(crate) const STREAMS_FIELD: &str = "streams";
/// The dependency slots of an application component.
pub(crate) const STORAGE_SLOT: &str = "storage";
pub(crate) const IDENTITY_SLOT: &str = "identity";
pub(crate) const ADMISSION_SLOT: &str = "admission";

/// Builds an application component. DrasiLib calls it when it creates the
/// component and again whenever it recreates it.
///
/// A closure `Fn(ApplicationContext) -> anyhow::Result<ConstructedComponent>`
/// is a constructor.
///
/// The component must have the descriptor the context gives
/// ([`ApplicationContext::descriptor`]) and describe itself as DrasiLib
/// declares it: a source over `admission` as durable, any other source as
/// volatile, and every other component as undeclared. [`ApplicationSource`]
/// and [`ApplicationReaction`] do.
///
/// [`ApplicationSource`]: crate::application::ApplicationSource
/// [`ApplicationReaction`]: crate::application::ApplicationReaction
pub trait ApplicationConstructor: Send + Sync + 'static {
    /// Builds the component from what DrasiLib assigned and bound for it.
    ///
    /// # Errors
    ///
    /// An error fails this creation of the component, which the graph
    /// retries.
    fn construct(&self, context: ApplicationContext) -> anyhow::Result<ConstructedComponent>;

    /// Whether the component is a reaction whose input is a snapshot input
    /// (3.6): its descriptor has a bootstrap input for `in`, and at every
    /// start it receives each producer's current contents, then the changes
    /// after them. An [`ApplicationReaction`] built for the context does
    /// this. Default: `false`, the reaction receives changes only. See
    /// [`snapshot_input`].
    ///
    /// [`ApplicationReaction`]: crate::application::ApplicationReaction
    fn snapshot_input(&self) -> bool {
        false
    }
}

/// The constructor `constructor` of an application reaction whose input is a
/// snapshot input ([`ApplicationConstructor::snapshot_input`]).
pub fn snapshot_input(constructor: impl ApplicationConstructor) -> impl ApplicationConstructor {
    SnapshotInput(constructor)
}

struct SnapshotInput<C>(C);

impl<C: ApplicationConstructor> ApplicationConstructor for SnapshotInput<C> {
    fn construct(&self, context: ApplicationContext) -> anyhow::Result<ConstructedComponent> {
        self.0.construct(context)
    }

    fn snapshot_input(&self) -> bool {
        true
    }
}

impl<F> ApplicationConstructor for F
where
    F: Fn(ApplicationContext) -> anyhow::Result<ConstructedComponent> + Send + Sync + 'static,
{
    fn construct(&self, context: ApplicationContext) -> anyhow::Result<ConstructedComponent> {
        self(context)
    }
}

/// What DrasiLib assigned and bound for an application component; only what
/// the definition gives it (3.12).
#[non_exhaustive]
pub struct ApplicationContext {
    /// The component's name in the definition.
    pub name: ComponentName,
    /// The ID DrasiLib assigned.
    pub component_id: ComponentId,
    /// The instance's ID.
    pub instance_id: String,
    /// The graph's ID.
    pub graph_id: String,
    /// The stream name of each output port.
    pub streams: BTreeMap<PortId, StreamId>,
    /// The journal's admission service, for a source with `admission`.
    pub admission: Option<Arc<SourceAdmission>>,
    /// The component's store, when it names a `storage`; for a reaction with
    /// `delivery`, its delivery store (a `deliveryReaction` resource on that
    /// store) instead.
    pub storage: Option<ResourceHandle>,
    /// The credentials provider, when it names an `identity`.
    pub identity: Option<ResourceHandle>,
    descriptor: ComponentDescriptor,
}

impl ApplicationContext {
    /// The descriptor the component must have: its ID and the ports of its
    /// role, with the schemas the definition's connections give them.
    pub fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    /// The stream of output port `port`.
    pub fn stream(&self, port: &str) -> Option<&StreamId> {
        self.streams
            .iter()
            .find(|(id, _)| id.as_str() == port)
            .map(|(_, stream)| stream)
    }
}

/// The constructors the program supplies, by component name. Clones share
/// them, so a constructor supplied to a running instance is used at the next
/// creation.
#[derive(Clone, Default)]
pub(crate) struct ApplicationComponents(
    Arc<RwLock<BTreeMap<String, Arc<dyn ApplicationConstructor>>>>,
);

impl ApplicationComponents {
    pub(crate) fn insert(&self, name: String, constructor: Arc<dyn ApplicationConstructor>) {
        self.0.write_recover().insert(name, constructor);
    }

    fn get(&self, name: &str) -> Option<Arc<dyn ApplicationConstructor>> {
        self.0.read_recover().get(name).cloned()
    }

    pub(crate) fn names(&self) -> BTreeSet<String> {
        self.0.read_recover().keys().cloned().collect()
    }

    /// The names whose constructor declares a snapshot input.
    pub(crate) fn snapshot_inputs(&self) -> BTreeSet<String> {
        self.0
            .read_recover()
            .iter()
            .filter(|(_, constructor)| constructor.snapshot_input())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The factories of the application kinds, which call these
    /// constructors.
    pub(crate) fn factories(&self) -> anyhow::Result<Vec<Arc<dyn ComponentFactory>>> {
        KINDS
            .iter()
            .map(|(role, kind)| {
                Ok(
                    Arc::new(ApplicationFactory::new(*role, kind, self.clone())?)
                        as Arc<dyn ComponentFactory>,
                )
            })
            .collect()
    }
}

/// The identity of the application kind of `role`.
pub(crate) fn implementation(role: ComponentRole) -> anyhow::Result<ImplementationIdentity> {
    let kind = KINDS
        .iter()
        .find(|(each, _)| *each == role)
        .map(|(_, kind)| *kind)
        .ok_or_else(|| anyhow::anyhow!("no application kind for {role:?}"))?;
    Ok(ImplementationIdentity::try_new(kind, VERSION)?)
}

/// The factory of the application kind `implementation`, which declares
/// an application component (5.5) without its constructor: DrasiLib declares
/// what an application component provides and requires, so a
/// configuration is matched before the program supplies it.
pub(crate) fn declaring_factory(
    implementation: &ImplementationIdentity,
) -> Option<Arc<dyn ComponentFactory>> {
    let (role, kind) = KINDS
        .iter()
        .find(|(_, kind)| implementation.name.as_ref() == *kind)?;
    ApplicationFactory::new(*role, kind, ApplicationComponents::default())
        .ok()
        .map(|factory| Arc::new(factory) as Arc<dyn ComponentFactory>)
}

/// Whether `implementation` is an application kind.
pub(crate) fn is_application(implementation: &ImplementationIdentity) -> bool {
    KINDS
        .iter()
        .any(|(_, kind)| implementation.name.as_ref() == *kind)
}

struct ApplicationFactory {
    descriptor: FactoryDescriptor,
    components: ApplicationComponents,
}

impl ApplicationFactory {
    fn new(
        role: ComponentRole,
        kind: &str,
        components: ApplicationComponents,
    ) -> anyhow::Result<Self> {
        let field = |value_type, required| ConfigurationField {
            value_type,
            required,
            secret: false,
            constraint: None,
        };
        let optional = |role| ResourceRequirement {
            role,
            minimum: 0,
            maximum: Some(1),
            concrete_type: None,
        };
        let mut dependencies = BTreeMap::from([
            (
                Arc::from(STORAGE_SLOT),
                optional(ResourceRole::IndexBackend),
            ),
            (Arc::from(IDENTITY_SLOT), optional(ResourceRole::Identity)),
        ]);
        if role == ComponentRole::Source {
            dependencies.insert(
                Arc::from(ADMISSION_SLOT),
                optional(ResourceRole::StateStore),
            );
        }
        Ok(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(kind, VERSION)?,
                role,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from(STREAMS_FIELD),
                        field(ConfigurationType::Object, false),
                    )]),
                    allow_additional: false,
                },
                dependencies,
            },
            components,
        })
    }

    fn bound(specification: &ComponentSpecification, slot: &str) -> bool {
        specification
            .dependencies
            .get(slot)
            .is_some_and(|resources| !resources.is_empty())
    }
}

#[async_trait]
impl ComponentFactory for ApplicationFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    /// An application source publishes admitted input under its admission
    /// journal's restart-stable producer identity, and channel input under a
    /// new volatile identity on every construction. An application reaction
    /// whose constructor declares a snapshot input (its descriptor has a
    /// bootstrap input) requires its producers' starting state; any other
    /// declares nothing.
    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        Ok(match self.descriptor.role {
            ComponentRole::Source => drasi_contracts::InstanceDeclaration::origin_outputs(
                &request.specification.descriptor,
                Self::bound(request.specification, ADMISSION_SLOT),
            ),
            ComponentRole::Reaction => {
                super::reaction::application_reaction_declaration(&request.specification.descriptor)
            }
            _ => drasi_contracts::InstanceDeclaration::undeclared(),
        })
    }

    /// A source's outputs carry a producer identity; a reaction with a
    /// snapshot input requires `startingState` of its producers.
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        match self.descriptor.role {
            ComponentRole::Source => drasi_contracts::KindCapabilities::origin_outputs(),
            ComponentRole::Reaction => drasi_contracts::KindCapabilities::new().with_may_require(
                drasi_contracts::Claim::any_input(drasi_contracts::Capability::StartingState),
            ),
            _ => drasi_contracts::KindCapabilities::new(),
        }
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    /// The program builds the component again; nothing else about it can
    /// change in place (3.12).
    fn plan_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<ComponentUpdatePlan> {
        anyhow::ensure!(
            current == proposed,
            "an application component cannot change in place; only its name can change"
        );
        Ok(ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Preserve,
        })
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        let configuration = context.configuration();
        // The program knows its components by name, never by ID.
        let name = context.component_name().clone();
        let constructor = self.components.get(name.as_str()).ok_or_else(|| {
            ComponentCreationError::retryable(anyhow::anyhow!(
                "`{name}` requires an application component of the program [R3]; the program \
                 supplies no constructor for `{name}`: supply one \
                 (`DrasiLibBuilder::with_application_component`)"
            ))
        })?;
        let mut streams = BTreeMap::new();
        if let Some(Value::Object(entries)) = configuration.get(STREAMS_FIELD) {
            for (port, stream) in entries {
                let stream = stream.as_str().ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "the stream of port {port} is not text"
                    ))
                })?;
                streams.insert(
                    PortId::try_new(port.as_str()).map_err(ComponentCreationError::terminal)?,
                    StreamId::try_new(stream).map_err(ComponentCreationError::terminal)?,
                );
            }
        }
        let handle = |slot: &str| -> Result<Option<ResourceHandle>, ComponentCreationError> {
            if !Self::bound(&context.specification, slot) {
                return Ok(None);
            }
            Ok(context
                .resource_handles(slot)
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next())
        };
        let (storage, identity) = (handle(STORAGE_SLOT)?, handle(IDENTITY_SLOT)?);
        let admission = if Self::bound(&context.specification, ADMISSION_SLOT) {
            let channel = context
                .resources::<QosChannel>(ADMISSION_SLOT)
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next();
            match (channel, context.specification.descriptor.ports().first()) {
                (Some(channel), Some(port)) => Some(
                    SourceAdmission::new(channel, port.id().clone())
                        .await
                        .map_err(ComponentCreationError::terminal)?,
                ),
                _ => None,
            }
        } else {
            None
        };
        let descriptor = context.specification.descriptor.clone();
        let constructed = constructor
            .construct(ApplicationContext {
                name: name.clone(),
                component_id: context.component_id.clone(),
                instance_id: context.instance_id.to_string(),
                graph_id: context.graph_id.to_string(),
                streams,
                admission,
                storage,
                identity,
                descriptor: descriptor.clone(),
            })
            .map_err(|error| {
                ComponentCreationError::retryable(error.context(format!(
                    "application component `{name}` was not constructed"
                )))
            })?;
        if constructed.descriptor() != &descriptor {
            return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                "the constructor of application component `{name}` built a component whose descriptor differs from ApplicationContext::descriptor"
            )));
        }
        Ok(constructed)
    }
}
