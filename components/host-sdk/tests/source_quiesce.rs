// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plugin source whose `next` is in flight when a graph change quiesces it.
//! The graph drops the in-flight `next`, which cancels the plugin's NEXT, so
//! a source's `next` must be cancel-safe (`Source::next`). One that
//! takes an item and returns it in one step, advancing its position as it
//! returns, loses nothing: the next `next` takes the following item.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    ComponentDescriptor, ComponentRole, GraphChangeCodec, ImplementationIdentity, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, StreamId,
};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{ApplicationContext, ApplicationReaction};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::{ComponentName, ConstructedComponent};
use drasi_lib::DrasiLib;
use drasi_plugin_sdk as sdk;
use tokio::sync::Notify;

const WAIT: Duration = Duration::from_secs(30);
const KIND: &str = "test.source/quiesced";

/// What the test and the source share, by the source's `feed` setting.
struct Feed {
    items: Mutex<VecDeque<i64>>,
    available: Notify,
    waiting: AtomicBool,
    waiting_changed: Notify,
    /// `next` calls dropped before they returned.
    cancelled: AtomicU64,
}

impl Feed {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            items: Mutex::new(VecDeque::new()),
            available: Notify::new(),
            waiting: AtomicBool::new(false),
            waiting_changed: Notify::new(),
            cancelled: AtomicU64::new(0),
        })
    }

    fn push(&self, value: i64) {
        self.items.lock().expect("items").push_back(value);
        self.available.notify_one();
    }

    async fn wait_until_waiting(&self) -> Result<()> {
        tokio::time::timeout(WAIT, async {
            loop {
                let changed = self.waiting_changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if self.waiting.load(Ordering::Acquire) {
                    return;
                }
                changed.await;
            }
        })
        .await
        .context("source did not enter an empty next() wait")
    }
}

fn feeds() -> &'static Mutex<HashMap<String, Arc<Feed>>> {
    static FEEDS: OnceLock<Mutex<HashMap<String, Arc<Feed>>>> = OnceLock::new();
    FEEDS.get_or_init(Default::default)
}

fn feed(name: &str) -> Arc<Feed> {
    feeds()
        .lock()
        .expect("feeds")
        .entry(name.to_owned())
        .or_insert_with(Feed::new)
        .clone()
}

struct Factory;

impl sdk::Factory for Factory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            sdk::Factory::metadata(self).configuration,
            sdk::config::PublishedDetails {
                fields: sdk::Factory::metadata(self)
                    .configuration
                    .fields
                    .into_keys()
                    .map(|name| {
                        let details = sdk::config::PublishedFieldDetails {
                            description: format!("Fixture field {name}."),
                            ..Default::default()
                        };
                        (name, details)
                    })
                    .collect(),
            },
        )
    }

    fn declare(
        &self,
        _request: &sdk::wire::DeclareRequest,
    ) -> Result<sdk::contracts::InstanceDeclaration> {
        Ok(sdk::contracts::InstanceDeclaration::undeclared())
    }

    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(KIND, "1").expect("fixture identity"),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::from_fields([(
                "feed",
                sdk::config::ValueType::String,
                true,
            )]),
            ports: vec![PortDescriptor::new(
                PortId::try_new("out").expect("fixture port"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: None,
            capabilities: Default::default(),
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _: sdk::ServiceBindings,
    ) -> Result<sdk::CreatedComponent> {
        let descriptor = self.metadata().descriptor(request.id.clone())?;
        let stream = StreamId::try_new(format!("{}/out", descriptor.id()))?;
        Ok(sdk::Component::Source(Box::new(Source {
            descriptor,
            configuration: request.configuration.clone(),
            feed: feed(request.configuration["feed"].as_str().context("feed")?),
            stream,
        }))
        .into())
    }
}

struct Source {
    descriptor: ComponentDescriptor,
    configuration: serde_json::Value,
    feed: Arc<Feed>,
    stream: StreamId,
}

/// Counts a `next` dropped before it returned.
struct InFlight<'a> {
    feed: &'a Feed,
    returned: bool,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.feed.waiting.store(false, Ordering::Release);
        if !self.returned {
            self.feed.cancelled.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[async_trait]
impl sdk::PluginComponent for Source {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(self.configuration.clone())
    }

    sdk::passive_lifecycle!(initialize, start, stop, pause, resume, dispose);
}

#[async_trait]
impl sdk::PluginSource for Source {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let mut in_flight = InFlight {
            feed: &self.feed,
            returned: false,
        };
        // Waits for an item, then takes it and returns it without another
        // wait: its position advances as it returns.
        let value = loop {
            if let Some(value) = self.feed.items.lock().expect("items").pop_front() {
                break value;
            }
            self.feed.waiting.store(true, Ordering::Release);
            self.feed.waiting_changed.notify_waiters();
            self.feed.available.notified().await;
            self.feed.waiting.store(false, Ordering::Release);
        };
        in_flight.returned = true;
        let mut properties = ElementPropertyMap::new();
        properties.insert("value", ElementValue::Integer(value));
        let envelope = GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("feed", &value.to_string()),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: u64::try_from(value)?,
                    },
                    properties,
                },
            },
            self.stream.clone(),
            u64::try_from(value)?,
            None,
        )?;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope,
        }))
    }
}

/// What an application reaction received: the values of its items.
#[derive(Clone, Default)]
struct Received {
    values: Arc<Mutex<Vec<i64>>>,
    changed: Arc<Notify>,
}

impl Received {
    fn values(&self) -> Vec<i64> {
        self.values.lock().expect("values").clone()
    }

    async fn wait(&self, count: usize) -> Result<Vec<i64>> {
        tokio::time::timeout(WAIT, async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if self.values().len() >= count {
                    return;
                }
                changed.await;
            }
        })
        .await
        .with_context(|| format!("received {:?}", self.values()))?;
        Ok(self.values())
    }

    fn reaction(&self) -> impl Fn(ApplicationContext) -> Result<ConstructedComponent> {
        let received = self.clone();
        move |context: ApplicationContext| {
            let received = received.clone();
            let reaction = ApplicationReaction::callback_for(&context, move |input| {
                let received = received.clone();
                async move {
                    for change in GraphChangeCodec::decode_changes(&input.envelope)? {
                        if let SourceChange::Insert { element } = change {
                            if let Some(ElementValue::Integer(value)) =
                                element.properties().get("value")
                            {
                                received.values.lock().expect("values").push(*value);
                            }
                        }
                    }
                    received.changed.notify_waiters();
                    Ok(())
                }
            })?;
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        }
    }
}

fn definition(feed: &str, observed: bool) -> String {
    let observer = if observed {
        "\n  observer: {kind: drasi.reaction/application, completion: handled, inputs: [feed]}"
    } else {
        ""
    };
    format!(
        r#"
version: 1
sources:
  feed: {{kind: {KIND}, config: {{feed: {feed}}}}}
reactions:
  collector: {{kind: drasi.reaction/application, completion: handled, inputs: [feed]}}{observer}
"#
    )
}

struct Instance {
    core: DrasiLib,
    collector: Received,
}

impl Instance {
    async fn start(feed: &str) -> Result<Self> {
        let mut plugins = PluginRegistry::new();
        plugins.register_plugin(PluginLibrary::from_definition(sdk::PluginDefinition::new(
            "test.source/quiesced",
            "1",
            vec![Arc::new(Factory)],
            vec![GraphChangeCodec::schema()],
        )?)?)?;
        let resources = HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        let collector = Received::default();
        let core = DrasiLib::builder()
            .with_component_factories(plugins.factory_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_application_component("collector", collector.reaction())
            .with_definition_yaml(definition(feed, false))
            .build()
            .await?;
        tokio::time::timeout(WAIT, core.start()).await??;
        for name in ["feed", "collector"] {
            tokio::time::timeout(
                WAIT,
                core.graph_control()?
                    .component_handle_by_name(&ComponentName::try_new(name)?)?
                    .wait_started(),
            )
            .await??;
        }
        Ok(Self { core, collector })
    }

    /// Adds a second subscriber of the source: a graph change that
    /// quiesces it.
    async fn add_observer(&self, feed: &str) -> Result<()> {
        self.core
            .supply_application_component("observer", Received::default().reaction())?;
        tokio::time::timeout(
            WAIT,
            self.core
                .apply(GraphDefinition::from_yaml(&definition(feed, true))?),
        )
        .await??;
        // The change is accepted, then realized.
        let observer = ComponentName::try_new("observer")?;
        tokio::time::timeout(WAIT, async {
            loop {
                if let Some(handle) = self
                    .core
                    .graph_control()
                    .ok()
                    .and_then(|control| control.component_handle_by_name(&observer).ok())
                {
                    return handle.wait_started().await;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        Ok(())
    }
}

/// A `next` waiting for its item when a graph change quiesces the source is
/// dropped; the item reaches the subscriber after the change, and nothing
/// is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_graph_change_that_drops_an_in_flight_next_loses_nothing() -> Result<()> {
    let name = "waiting";
    let feed = feed(name);
    let instance = Instance::start(name).await?;
    feed.push(1);
    assert_eq!(instance.collector.wait(1).await?, [1]);
    feed.wait_until_waiting().await?;

    instance.add_observer(name).await?;
    assert!(
        feed.cancelled.load(Ordering::SeqCst) > 0,
        "the graph change dropped the source's in-flight next"
    );
    feed.push(2);
    feed.push(3);
    assert_eq!(instance.collector.wait(3).await?, [1, 2, 3]);
    tokio::time::timeout(WAIT, instance.core.shutdown())
        .await?
        .result?;
    Ok(())
}
