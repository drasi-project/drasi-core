// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::fmt;

use futures_util::future::BoxFuture;
use serde_json::Value;

use super::{
    secret, BootstrapProvider, Build, ChangeStream, Component, ContinuousModel, Data, Error, Loss,
    Outputs, Planned, Ports, Present, Reaction, Record, Result, Service, Settings, Source,
    StartRequest, StateView, Step, StopMode,
};
use crate::{Kind, Role};

/// What the graph calls on an object of any role. Every [`Component`] has it.
pub trait AnyComponent: Send + Sync + 'static {
    /// Calls [`Component::initialize`].
    fn initialize(&mut self) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::start`].
    fn start(&mut self) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::pause`].
    fn pause(&mut self) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::resume`].
    fn resume(&mut self) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::stop`].
    fn stop(&mut self, mode: StopMode) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::dispose`].
    fn dispose(&mut self, data: Data) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::settings_changed`] with settings in JSON.
    fn settings_changed(&self, new: Value) -> BoxFuture<'_, Result<()>>;
    /// Calls [`Component::present_state`]. `state` is the state of the component as
    /// it was when the reader took its place, and the answer comes from it only: a
    /// component that gives a present state keeps what it gives in its state. There
    /// is no snapshot of an index store, so the component does not read its index
    /// for this.
    fn present_state<'a>(
        &'a self,
        port: &'a str,
        state: &'a StateView,
    ) -> BoxFuture<'a, Result<Present>>;
}

impl<C: Component> AnyComponent for C {
    fn initialize(&mut self) -> BoxFuture<'_, Result<()>> {
        Box::pin(Component::initialize(self))
    }

    fn start(&mut self) -> BoxFuture<'_, Result<()>> {
        Box::pin(Component::start(self))
    }

    fn pause(&mut self) -> BoxFuture<'_, Result<()>> {
        Box::pin(Component::pause(self))
    }

    fn resume(&mut self) -> BoxFuture<'_, Result<()>> {
        Box::pin(Component::resume(self))
    }

    fn stop(&mut self, mode: StopMode) -> BoxFuture<'_, Result<()>> {
        Box::pin(Component::stop(self, mode))
    }

    fn dispose(&mut self, data: Data) -> BoxFuture<'_, Result<()>> {
        Box::pin(Component::dispose(self, data))
    }

    fn settings_changed(&self, new: Value) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let new = C::Settings::from_json(&new)?;
            Component::settings_changed(self, new).await
        })
    }

    fn present_state<'a>(
        &'a self,
        port: &'a str,
        state: &'a StateView,
    ) -> BoxFuture<'a, Result<Present>> {
        Box::pin(Component::present_state(self, port, state))
    }
}

/// What the graph calls on a source.
pub trait SourceObject: AnyComponent {
    /// Calls [`Source::run`].
    fn run<'a>(&'a self, out: &'a Outputs) -> BoxFuture<'a, Result<()>>;
}

impl<C: Source> SourceObject for C {
    fn run<'a>(&'a self, out: &'a Outputs) -> BoxFuture<'a, Result<()>> {
        Box::pin(Source::run(self, out))
    }
}

/// What the graph calls on a continuous model.
pub trait ContinuousModelObject: AnyComponent {
    /// Calls [`ContinuousModel::step`].
    fn step<'a>(&'a self, record: Record, step: &'a mut Step<'_>) -> BoxFuture<'a, Result<()>>;
    /// Calls [`ContinuousModel::run`].
    fn run(&self) -> BoxFuture<'_, Result<()>>;
}

impl<C: ContinuousModel> ContinuousModelObject for C {
    fn step<'a>(&'a self, record: Record, step: &'a mut Step<'_>) -> BoxFuture<'a, Result<()>> {
        Box::pin(ContinuousModel::step(self, record, step))
    }

    fn run(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(ContinuousModel::run(self))
    }
}

/// What the graph calls on a reaction.
pub trait ReactionObject: AnyComponent {
    /// Calls [`Reaction::step`].
    fn step<'a>(&'a self, record: Record, step: &'a mut Step<'_>) -> BoxFuture<'a, Result<()>>;
    /// Calls [`Reaction::run`].
    fn run(&self) -> BoxFuture<'_, Result<()>>;
}

impl<C: Reaction> ReactionObject for C {
    fn step<'a>(&'a self, record: Record, step: &'a mut Step<'_>) -> BoxFuture<'a, Result<()>> {
        Box::pin(Reaction::step(self, record, step))
    }

    fn run(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(Reaction::run(self))
    }
}

/// What the graph calls on a bootstrap provider.
pub trait BootstrapProviderObject: AnyComponent {
    /// Calls [`BootstrapProvider::provide`].
    fn provide<'a>(&'a self, request: &'a StartRequest) -> BoxFuture<'a, Result<ChangeStream>>;
}

impl<C: BootstrapProvider> BootstrapProviderObject for C {
    fn provide<'a>(&'a self, request: &'a StartRequest) -> BoxFuture<'a, Result<ChangeStream>> {
        Box::pin(BootstrapProvider::provide(self, request))
    }
}

/// What the graph calls on a service.
pub trait ServiceObject: AnyComponent {
    /// Calls [`Service::run`].
    fn run(&self) -> BoxFuture<'_, Result<()>>;
}

impl<C: Service> ServiceObject for C {
    fn run(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(Service::run(self))
    }
}

/// A component as the graph holds it: an object that has forgotten its type, by
/// its role.
pub enum ComponentObject {
    /// A source.
    Source(Box<dyn SourceObject>),
    /// A continuous model.
    ContinuousModel(Box<dyn ContinuousModelObject>),
    /// A reaction.
    Reaction(Box<dyn ReactionObject>),
    /// A bootstrap provider.
    BootstrapProvider(Box<dyn BootstrapProviderObject>),
    /// A service.
    Service(Box<dyn ServiceObject>),
}

impl ComponentObject {
    /// The role.
    pub fn role(&self) -> Role {
        match self {
            Self::Source(_) => Role::Source,
            Self::ContinuousModel(_) => Role::ContinuousModel,
            Self::Reaction(_) => Role::Reaction,
            Self::BootstrapProvider(_) => Role::BootstrapProvider,
            Self::Service(_) => Role::Service,
        }
    }

    /// What every role has.
    pub fn any(&self) -> &dyn AnyComponent {
        match self {
            Self::Source(object) => object.as_ref(),
            Self::ContinuousModel(object) => object.as_ref(),
            Self::Reaction(object) => object.as_ref(),
            Self::BootstrapProvider(object) => object.as_ref(),
            Self::Service(object) => object.as_ref(),
        }
    }

    /// What every role has, for the hooks.
    pub fn any_mut(&mut self) -> &mut dyn AnyComponent {
        match self {
            Self::Source(object) => object.as_mut(),
            Self::ContinuousModel(object) => object.as_mut(),
            Self::Reaction(object) => object.as_mut(),
            Self::BootstrapProvider(object) => object.as_mut(),
            Self::Service(object) => object.as_mut(),
        }
    }
}

impl fmt::Debug for ComponentObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ComponentObject({})", self.role().words())
    }
}

/// The type of a component, for the graph: everything that it can ask before
/// there is an object.
#[derive(Clone, Copy)]
pub struct ComponentType {
    kind: Kind<'static>,
    gives_state: bool,
    settings_schema: fn() -> Value,
    ports: fn(&Value, &mut Ports) -> Result<()>,
    loses: fn(&Planned<'_, Value>) -> Result<Loss>,
    build: fn(&Value, &Build) -> Result<ComponentObject>,
}

impl ComponentType {
    /// The type of the component `C`.
    ///
    /// # Errors
    ///
    /// Returns a permanent error when its kind is not
    /// `<publisher>.<role>/<name>`, and when a setting has the mark `live` and the
    /// component has no `settings_changed`.
    pub fn of<C: Component>() -> Result<Self> {
        if C::Settings::HAS_LIVE && !C::TAKES_NEW_SETTINGS {
            return Err(Error::permanent(format!(
                "`{}` has a setting with the mark `live`, and no `settings_changed` to take it",
                C::KIND
            )));
        }
        Ok(Self {
            kind: Kind::parse(C::KIND).map_err(Error::permanent)?,
            gives_state: C::GIVES_STATE,
            settings_schema: C::Settings::json_schema,
            ports: |settings, ports| {
                let settings = secret::with_stand_ins(|| C::Settings::from_json(settings))?;
                C::ports(&settings, ports)
            },
            loses: |change| {
                C::loses(&Planned {
                    instance_id: change.instance_id,
                    name: change.name,
                    old: &C::Settings::from_json(change.old)?,
                    new: &C::Settings::from_json(change.new)?,
                    inputs_changed: change.inputs_changed,
                    transforms_changed: change.transforms_changed.clone(),
                })
            },
            build: |settings, build| {
                Ok(C::build(C::Settings::from_json(settings)?, build)?.into_object())
            },
        })
    }

    /// The kind, which has the role.
    pub fn kind(&self) -> Kind<'static> {
        self.kind
    }

    /// Returns whether the component has a `present_state`. A reader of one
    /// that has none starts empty. What counts for a reader is its port, which
    /// can give none all the same: [`super::graph_side::ReadOutPort::gives_state`].
    pub fn gives_state(&self) -> bool {
        self.gives_state
    }

    /// The JSON schema of the settings.
    pub fn settings_schema(&self) -> Value {
        (self.settings_schema)()
    }

    /// The ports of a component with these settings. A secret in them is not read:
    /// the component sees a stand-in, and the JSON can have anything in its place,
    /// such as the reference to the secret.
    ///
    /// # Errors
    ///
    /// Returns an error for settings that do not fit, and for ports that the
    /// role cannot have (Rule K3).
    pub fn ports(&self, settings: &Value) -> Result<Ports> {
        let mut ports = Ports::default();
        (self.ports)(settings, &mut ports)?;
        if !self.gives_state {
            ports.without_present_state();
        }
        ports.check(self.kind.role())?;
        Ok(ports)
    }

    /// What a planned change of a component loses (Rule G6). This is what the
    /// graph asks: `change` names the component.
    ///
    /// # Errors
    ///
    /// Returns an error for settings that do not fit, or when the component
    /// refuses the change.
    pub fn loss_of(&self, change: &Planned<'_, Value>) -> Result<Loss> {
        (self.loses)(change)
    }

    /// Builds an object.
    ///
    /// # Errors
    ///
    /// Returns an error for settings that do not fit, or the error of the
    /// component.
    pub fn build(&self, settings: &Value, build: &Build) -> Result<ComponentObject> {
        let object = (self.build)(settings, build)?;
        self.kind
            .check_role(object.role())
            .map_err(Error::permanent)?;
        Ok(object)
    }
}

impl fmt::Debug for ComponentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ComponentType({})", self.kind.as_str())
    }
}
