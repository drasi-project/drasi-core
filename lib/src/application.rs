// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The components that DrasiLib has for the program itself, inside its own graph.
//!
//! - The program's input, `drasi.source/application`: a source that sends what the
//!   program gives it ([`Entry::program_input`](crate::Entry::program_input) and
//!   [`DrasiLib::input`](crate::DrasiLib::input)).
//! - The program's function, `drasi.reaction/application`: a reaction that runs a
//!   function for each change ([`on_change`]).
//! - The results view, `drasi.reaction/results-view`: a reaction that keeps the rows of
//!   its inputs as they are now ([`ResultsView`]).
//! - The topology source, `drasi.source/topology`: a source that sends the graph itself
//!   as graph data.
//! - The source of configuration changes, `drasi.source/configuration-changes`: a source
//!   that sends each committed change of the definition.
//!
//! The definition has their entries, like every other. What the program holds of them
//! is not in the definition: the functions, which the program gives again after a
//! restart, and the hands ([`ProgramInput`], [`ResultsView`]), which it asks for.

mod configuration;
mod function;
mod input;
mod results;
pub(crate) mod supplied;
mod topology;

use std::{
    collections::BTreeMap,
    marker::PhantomData,
    sync::{Arc, Mutex, OnceLock},
};

use drasi_contracts::{
    contract::{self, Build, Component, ComponentObject, ComponentType, Settings, StateView},
    sync::MutexExt as _,
    ComponentId,
};
use serde_json::Value;

pub(crate) use configuration::ConfigurationJournal;
pub use function::{on_change, Function, OnChange, RowChange};
pub use input::ProgramInput;
pub use results::ResultsView;

use crate::graph::GraphInspector;

/// The kinds of the program's own components.
pub(crate) const INPUT_KIND: &str = <input::Input as Component>::KIND;
pub(crate) const VIEW_KIND: &str = <results::View as Component>::KIND;

/// Whether the components of `kind` are the program's own.
pub(crate) fn is_programs_own(kind: &str) -> bool {
    [
        INPUT_KIND,
        VIEW_KIND,
        <function::Runs as Component>::KIND,
        <topology::Topology as Component>::KIND,
        <configuration::ConfigurationChanges as Component>::KIND,
    ]
    .contains(&kind)
}

/// They have no settings.
#[derive(contract::Settings)]
struct NoSettings {}

/// The answer to a build that did not come through [`Program::kinds`].
fn only_drasi_lib<T>() -> contract::Result<T> {
    let why = "only DrasiLib builds this component, for the program that it is in";
    Err(contract::Error::permanent(why))
}

/// Code that builds the components of one kind, in the place of
/// [`Component::build`].
pub(crate) trait Builds: Send + Sync {
    /// `state` reads the state of the component, as long as it is in the graph.
    fn build(
        &self,
        settings: &Value,
        build: &Build,
        state: StateView,
    ) -> contract::Result<ComponentObject>;

    /// Whether the program has still to give the function of the component `name`.
    fn waits_for_function(&self, _name: &str) -> bool {
        false
    }

    /// Whether the one object that it had is gone, so that it can never build again.
    fn has_no_object(&self) -> bool {
        false
    }
}

/// A function of the program that builds its components of the type `C`
/// ([`crate::DrasiLibBuilder::with_component_fn`]).
pub(crate) struct ByFunction<C, F>(F, PhantomData<fn() -> C>);

impl<C, F> ByFunction<C, F> {
    pub(crate) fn new(function: F) -> Self {
        Self(function, PhantomData)
    }
}

impl<C, F> Builds for ByFunction<C, F>
where
    C: Component,
    F: Fn(C::Settings, &Build) -> contract::Result<C> + Send + Sync,
{
    fn build(
        &self,
        settings: &Value,
        build: &Build,
        _state: StateView,
    ) -> contract::Result<ComponentObject> {
        let component = (self.0)(C::Settings::from_json(settings)?, build)?;
        Ok(component.into_object())
    }
}

/// A component type, and the code of the program that builds it when there is some.
pub(crate) type Kind = (ComponentType, Option<Arc<dyn Builds>>);

/// What the program and its components share.
#[derive(Clone, Default)]
pub(crate) struct Program(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// By the name of the reaction, because the program knows no id.
    functions: Mutex<BTreeMap<String, Function>>,
    /// The inputs whose object has been started.
    inputs: Mutex<BTreeMap<ComponentId, Arc<input::Gate>>>,
    views: Mutex<BTreeMap<ComponentId, Arc<results::Shared>>>,
    instance: OnceLock<Instance>,
}

/// What the components of DrasiLib read of the instance that they are in.
pub(crate) struct Instance {
    pub(crate) inspector: GraphInspector,
    pub(crate) journal: ConfigurationJournal,
}

impl Program {
    /// The kinds of the program's own components.
    pub(crate) fn kinds(&self) -> [(&'static str, contract::Result<Kind>); 5] {
        fn kind<C: Component>(
            code: impl Builds + 'static,
        ) -> (&'static str, contract::Result<Kind>) {
            let component = ComponentType::of::<C>();
            let code: Arc<dyn Builds> = Arc::new(code);
            (C::KIND, component.map(|component| (component, Some(code))))
        }
        [
            kind::<input::Input>(input::Inputs(self.clone())),
            kind::<function::Runs>(function::Functions(self.clone())),
            kind::<results::View>(results::Views(self.clone())),
            kind::<topology::Topology>(topology::Topologies(self.clone())),
            kind::<configuration::ConfigurationChanges>(configuration::Journals(self.clone())),
        ]
    }

    /// The instance is open: its graph and its journal are there to read.
    pub(crate) fn opened(&self, instance: Instance) {
        // An instance opens once.
        let _ = self.0.instance.set(instance);
    }

    fn instance(&self) -> contract::Result<&Instance> {
        let instance = self.0.instance.get();
        instance.ok_or_else(|| contract::Error::permanent("the instance is not open"))
    }

    /// Gives the function of the reaction `name`, and returns the one it had.
    pub(crate) fn give(&self, name: &str, function: Function) -> Option<Function> {
        let mut functions = self.0.functions.lock_recover();
        functions.insert(name.to_owned(), function)
    }

    /// Takes [`Self::give`] back, because the reaction was refused.
    pub(crate) fn take_back(&self, name: &str, before: Option<Function>) {
        let mut functions = self.0.functions.lock_recover();
        match before {
            Some(before) => functions.insert(name.to_owned(), before),
            None => functions.remove(name),
        };
    }

    fn view(&self, id: &ComponentId) -> Arc<results::Shared> {
        let mut views = self.0.views.lock_recover();
        views.entry(id.clone()).or_default().clone()
    }

    /// The instance has ended: each stream of changes ends.
    pub(crate) fn close(&self) {
        let views = std::mem::take(&mut *self.0.views.lock_recover());
        views.values().for_each(|view| view.close());
    }
}
