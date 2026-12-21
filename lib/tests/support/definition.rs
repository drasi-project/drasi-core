// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Instances seeded from a graph definition whose queries are
//! `drasi.continuous-model/query` continuous models, with application sources and
//! reactions the test feeds and reads.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};

use drasi_lib::application::{
    ApplicationContext, ApplicationReaction, ApplicationSource, ApplicationSourceHandle,
};
use drasi_lib::graph::{ComponentId, ComponentName, ConstructedComponent, InputEnvelope};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use tokio::sync::mpsc;

/// The host's resolver, which resolves the definition's resource entries.
pub fn host_resources() -> drasi_host_sdk::management::HostManagementResources {
    drasi_host_sdk::management::HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )
    .expect("host resources")
}

/// A builder seeded from the definition `yaml`, with the standard kinds, the
/// query plugin's kinds and the host's resolver.
pub fn builder(yaml: &str) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_component_factories(super::query::registry())
        .with_management_resources(Arc::new(host_resources()))
        .with_definition_yaml(yaml)
}

/// The application components of a definition: sources the test feeds and
/// reactions whose inputs it reads, available once DrasiLib has built them.
#[derive(Clone, Default)]
pub struct Application {
    sources: Arc<Mutex<BTreeMap<String, ApplicationSourceHandle>>>,
    reactions: Arc<Mutex<BTreeMap<String, mpsc::Receiver<InputEnvelope>>>>,
}

impl Application {
    /// Supplies the constructor of the application source `name`. A source
    /// with `admission` is built over its journal, and has no handle.
    pub fn source(&self, builder: DrasiLibBuilder, name: &str) -> DrasiLibBuilder {
        let sources = self.sources.clone();
        let key = name.to_owned();
        builder.with_application_component(name, move |context: ApplicationContext| {
            if context.admission.is_some() {
                let source = ApplicationSource::durable_for(&context)?;
                return Ok(ConstructedComponent::source(Box::new(source)));
            }
            let (source, handle) = ApplicationSource::channel_for(&context, capacity())?;
            sources.lock().expect("sources").insert(key.clone(), handle);
            Ok(ConstructedComponent::source(Box::new(source)))
        })
    }

    /// Supplies the constructor of the application reaction `name`, which
    /// accepts each input on a channel.
    pub fn reaction(&self, builder: DrasiLibBuilder, name: &str) -> DrasiLibBuilder {
        let reactions = self.reactions.clone();
        let key = name.to_owned();
        builder.with_application_component(name, move |context: ApplicationContext| {
            let (reaction, receiver) = ApplicationReaction::channel_for(&context, capacity())?;
            reactions
                .lock()
                .expect("reactions")
                .insert(key.clone(), receiver);
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        })
    }

    /// The handle of the source `name`.
    pub fn input(&self, name: &str) -> ApplicationSourceHandle {
        self.sources
            .lock()
            .expect("sources")
            .get(name)
            .cloned()
            .unwrap_or_else(|| panic!("the application source {name} was not built"))
    }

    /// The inputs of the reaction `name`, taken once.
    pub fn output(&self, name: &str) -> mpsc::Receiver<InputEnvelope> {
        self.reactions
            .lock()
            .expect("reactions")
            .remove(name)
            .unwrap_or_else(|| panic!("the application reaction {name} was not built"))
    }
}

fn capacity() -> NonZeroUsize {
    NonZeroUsize::new(64).expect("capacity")
}

/// The ID DrasiLib assigned the component `name`.
pub fn id(core: &DrasiLib, name: &str) -> ComponentId {
    core.graph_control()
        .expect("graph control")
        .component_handle_by_name(&ComponentName::try_new(name).expect("component name"))
        .expect("declared component")
        .id()
        .clone()
}
