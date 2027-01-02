// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The examples of the page of call sites for a host (section 3.1) and of a definition
//! (section 4), word for word. `lib/spec/overhaul/page_examples.py` compares the text.
//!
//! The kinds of the page whose plugins come later are here under their names, with their
//! settings and their ports. Each of them does what its script says.

// The examples of the page print.
#![allow(clippy::print_stdout)]

mod definitions;
mod host;
#[allow(dead_code)]
#[path = "../../../../lib/tests/support/kept_store.rs"]
mod kept_store;
/// The model of section 1.2 is the one of the page.
#[allow(dead_code)]
#[path = "../test_graph/components.rs"]
mod section_1;

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_contracts::{
    contract::{prelude::*, ComponentType},
    resources::ProviderReference,
    KindCapabilities,
};
use drasi_core::{
    graph::{InMemoryStateStore, IndexBundle, StateStore, StorageDurability},
    interface::{IndexError, IndexSet},
};
use drasi_lib::{
    definition::{ProviderDescriptor, ProviderRegistry, ResourceRole},
    graph::{
        ComponentId, ComponentTypeRegistry, ConfigurationResolver, ConfigurationResolverResource,
        ConfigurationSchema, ImplementationIdentity, QueryStateStoreResource, ResourceEntry,
        ResourceHandle, ResourceSpecification,
    },
    management::{ManagementResourceResolver, UnsupportedResourceEntry},
    PluginSet,
};
use drasi_scripted_components::{
    Script, ScriptedBootstrapProvider, ScriptedReaction, ScriptedSettings, ScriptedSource,
    ScriptedStateStore, Scripts,
};
use drasi_test_graph::{Setup, TestGraph};

/// An instance without an ID is `drasi-lib`, and a scripted component finds its script by the ID of
/// its instance. So the examples that build one without an ID, as the page has them, take turns.
static WITHOUT_AN_ID: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const ROCKSDB: &str = "drasi.state-store/rocksdb";
const FILE: &str = "drasi.secret-store/file";

/// The token that the secret store of the page has as `MAIL_TOKEN`.
const TOKEN: &str = "a token";

/// The plugins of a host, as the page has them.
#[derive(Clone)]
pub struct Plugins {
    /// What is in the stores that can keep a log.
    stores: Scripts,
    keep_a_log: bool,
}

impl Plugins {
    /// Each store has the indexes of single components.
    pub fn for_a_memory_graph() -> Self {
        Self {
            stores: Scripts::new(),
            keep_a_log: false,
        }
    }

    /// Each store can keep the log of a logged graph.
    pub fn that_keep_a_log() -> Self {
        Self {
            keep_a_log: true,
            ..Self::for_a_memory_graph()
        }
    }

    /// The script of the store `disk`.
    pub fn disk(&self) -> Script {
        self.stores.script("state-store/disk")
    }

    /// A test graph whose host has these plugins.
    pub fn graph(self, definition: impl Into<String>) -> Setup {
        TestGraph::from_yaml(definition).with_host(move |builder| builder.with_plugins(&self))
    }
}

impl PluginSet for Plugins {
    fn component_types(&self) -> anyhow::Result<ComponentTypeRegistry> {
        let mut types = ComponentTypeRegistry::default();
        for component in [
            ComponentType::of::<Counter>(),
            ComponentType::of::<OrderFile>(),
            ComponentType::of::<section_1::AtLeast>(),
            ComponentType::of::<ContinuousQuery>(),
            ComponentType::of::<OrderLog>(),
            ComponentType::of::<Webhook>(),
        ] {
            types.register(component.map_err(anyhow::Error::msg)?)?;
        }
        Ok(types)
    }

    fn provider_factories(&self) -> anyhow::Result<ProviderRegistry> {
        let kind = |role, kind: &str| {
            anyhow::Ok(ProviderDescriptor {
                role,
                implementation: ImplementationIdentity::try_new(kind, "1")?,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::new(),
                    allow_additional: true,
                },
                json_schema: None,
                kind_capabilities: KindCapabilities::new(),
                declare: None,
                validate: None,
            })
        };
        ProviderRegistry::with([
            kind(ResourceRole::StateStore, ROCKSDB)?,
            kind(ResourceRole::SecretStore, FILE)?,
        ])
    }

    fn management_resources(&self) -> anyhow::Result<Arc<dyn ManagementResourceResolver>> {
        Ok(Arc::new(self.clone()))
    }
}

#[async_trait]
impl ManagementResourceResolver for Plugins {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let purpose = specification.purpose;
        Ok(match entry {
            ResourceEntry::StateStore {
                provider: ProviderReference::Factory(provider),
                ..
            } if provider.kind == ROCKSDB && self.keep_a_log => {
                let store = self.stores.script(specification.id.as_str());
                QueryStateStoreResource::handle(purpose, Arc::new(ScriptedStateStore::new(&store)))
            }
            ResourceEntry::StateStore {
                provider: ProviderReference::Factory(provider),
                ..
            } if provider.kind == ROCKSDB => {
                QueryStateStoreResource::handle(purpose, Arc::new(Indexes))
            }
            ResourceEntry::SecretStore {
                provider: ProviderReference::Factory(provider),
            } if provider.kind == FILE => {
                let secrets = ConfigurationResolverResource(Arc::new(Secrets));
                ResourceHandle::new(purpose, Arc::new(secrets))
            }
            _ => return Err(UnsupportedResourceEntry::new(entry).into()),
        })
    }
}

/// A store for the indexes of single components, without an archive. No step fails in these
/// tests, so there is nothing that it has to undo.
pub struct Indexes;

#[async_trait]
impl StateStore for Indexes {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let in_memory = InMemoryStateStore.create_indexes(scope, owner).await?;
        let set = in_memory.indexes();
        let set = IndexSet {
            element_index: set.element_index.clone(),
            archive_index: set.archive_index.clone(),
            result_index: set.result_index.clone(),
            future_queue: set.future_queue.clone(),
            session_control: set.session_control.clone(),
        };
        Ok(IndexBundle::atomic(set).with_durability(self.durability()))
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::VOLATILE
    }
}

/// What the secret store of the page has.
struct Secrets;

#[async_trait]
impl ConfigurationResolver for Secrets {
    fn validate_reference(&self, key: &str) -> anyhow::Result<()> {
        anyhow::ensure!(key.starts_with("secret:"), "not a secret: {key}");
        Ok(())
    }

    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
        anyhow::ensure!(key == "secret:MAIL_TOKEN", "no secret {key}");
        Ok(TOKEN.into())
    }
}

/// A test graph whose host has the plugins of the page, with stores that keep a log.
pub fn with_the_plugins(definition: impl Into<String>) -> Setup {
    Plugins::that_keep_a_log().graph(definition)
}

/// The same, with stores that keep the indexes of single components.
pub fn in_memory(definition: impl Into<String>) -> Setup {
    Plugins::for_a_memory_graph().graph(definition)
}

/// A scripted component with these OUT ports.
fn scripted(outputs: &[&str]) -> ScriptedSettings {
    ScriptedSettings {
        setting: None,
        kept_setting: None,
        live_setting: None,
        password: None,
        inputs: None,
        outputs: Some(outputs.iter().map(ToString::to_string).collect()),
        without_present_state: Vec::new(),
        schemas: BTreeMap::new(),
        notices: Vec::new(),
        needs: Vec::new(),
        accepts: Vec::new(),
    }
}

#[allow(dead_code)]
#[derive(Settings)]
pub struct CounterSettings {
    /// The time between two orders, in milliseconds.
    #[setting(default = 1000, keeps_data)]
    every_ms: u64,
}

/// `example.source/counter`.
pub struct Counter(ScriptedSource);

#[component("example/counter")]
impl Source for Counter {
    type Settings = CounterSettings;

    fn ports(_: &CounterSettings, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    fn build(_: CounterSettings, build: &Build) -> Result<Self> {
        Ok(Self(ScriptedSource::build(scripted(&["orders"]), build)?))
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        self.0.run(out).await
    }
}

#[allow(dead_code)]
#[derive(Settings)]
pub struct PathSettings {
    /// The file.
    path: String,
}

/// `example.bootstrap-provider/order-file`.
pub struct OrderFile(ScriptedBootstrapProvider);

#[component("example/order-file")]
impl BootstrapProvider for OrderFile {
    type Settings = PathSettings;

    fn build(_: PathSettings, build: &Build) -> Result<Self> {
        Ok(Self(ScriptedBootstrapProvider::build(
            scripted(&[]),
            build,
        )?))
    }

    async fn provide(&self, request: &StartRequest) -> Result<ChangeStream> {
        self.0.provide(request).await
    }
}

/// `example.reaction/order-log`.
pub struct OrderLog(ScriptedReaction);

#[component("example/order-log")]
impl Reaction for OrderLog {
    type Settings = PathSettings;

    fn ports(_: &PathSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: PathSettings, build: &Build) -> Result<Self> {
        Ok(Self(ScriptedReaction::build(scripted(&[]), build)?))
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.0.step(record, step).await
    }
}

#[allow(dead_code)]
#[derive(Settings)]
pub struct WebhookSettings {
    #[setting(keeps_data)]
    url: String,
    #[setting(secret, keeps_data)]
    token: Secret,
}

/// `example.reaction/webhook`. The record of its build has the token as the password.
pub struct Webhook(ScriptedReaction);

#[component("example/webhook")]
impl Reaction for Webhook {
    type Settings = WebhookSettings;

    fn ports(_: &WebhookSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(settings: WebhookSettings, build: &Build) -> Result<Self> {
        let settings = ScriptedSettings {
            password: Some(settings.token),
            ..scripted(&[])
        };
        Ok(Self(ScriptedReaction::build(settings, build)?))
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.0.step(record, step).await
    }
}
