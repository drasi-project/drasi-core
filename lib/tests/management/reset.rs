// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a reset erases (7.3): a state change of a kind that cannot rebuild
//! its state erases the component's own state and keeps what the graph holds
//! for it, so its subscriber follows its output numbering on.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::*;
use drasi_lib::management::ApplyOptions;
use drasi_lib::DrasiLib;
use tokio::sync::mpsc;

use crate::support::definition::{self, id, Application};

const RESET_COUNTER_KIND: &str = "test.continuous-model/reset-counter";

/// A source the test feeds, a counter reading it and a reaction reading the
/// counter. The counter's `state` setting is a state setting.
fn graph(state: u64) -> String {
    format!(
        r#"
version: 1
sources:
  feed: {{kind: drasi.source/application}}
continuousModels:
  counter:
    kind: {RESET_COUNTER_KIND}
    bootstrap: none
    inputs: [feed]
    config: {{state: {state}}}
reactions:
  out: {{kind: drasi.reaction/application, completion: accepted, inputs: [counter]}}
"#
    )
}

/// What the counters of one factory keep, and how each was disposed.
#[derive(Default)]
struct Owned {
    /// Each counter's count: state it owns, kept by its component ID.
    counts: Mutex<BTreeMap<ComponentId, i64>>,
    disposals: Mutex<Vec<(DisposeReason, StateIntent)>>,
}

/// Counts what it reads, numbering its output itself from the floor the
/// graph hands it.
struct CounterFactory {
    descriptor: FactoryDescriptor,
    reconstructs: bool,
    owned: Arc<Owned>,
}

impl CounterFactory {
    fn new(reconstructs: bool, owned: Arc<Owned>) -> Arc<Self> {
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(RESET_COUNTER_KIND, "1")
                    .expect("kind"),
                role: ComponentRole::ContinuousModel,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("state"),
                        ConfigurationField {
                            value_type: ConfigurationType::Integer,
                            required: true,
                            secret: false,
                            constraint: None,
                        },
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            reconstructs,
            owned,
        })
    }
}

fn port(name: &str) -> PortId {
    PortId::try_new(name).expect("port")
}

#[async_trait]
impl ComponentFactory for CounterFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    /// `state` is its state fingerprint: a change of it is a state change.
    fn declare(&self, context: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        let state = serde_json::to_value(context.configuration.get("state"))?;
        Ok(
            InstanceDeclaration::undeclared().with_fingerprints(Fingerprints::of(
                1,
                &state,
                &serde_json::Value::Null,
            )),
        )
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    fn primary_ports(&self) -> PortPrimaries {
        PortPrimaries::new(Some(port("in")), Some(port("out")))
    }
    fn supports_state_reconstruction(&self) -> bool {
        self.reconstructs
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = match configuration {
            ConfigurationValue::Object(members) => members,
            ConfigurationValue::Literal(serde_json::Value::Object(members)) => members
                .into_iter()
                .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
                .collect(),
            other => anyhow::bail!("a counter's configuration is an object, not {other:?}"),
        };
        let ports = [("in", PortDirection::Input), ("out", PortDirection::Output)]
            .into_iter()
            .map(|(name, direction)| {
                PortDescriptor::new(
                    port(name),
                    direction,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )
            })
            .collect();
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, ports)?,
            role: ComponentRole::ContinuousModel,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::continuous_model(Box::new(Counter {
            descriptor: context.specification.descriptor.clone(),
            stream: StreamId::try_new(format!("{}/out", context.component_id)).expect("stream"),
            sequence: 0,
            owned: self.owned.clone(),
        })))
    }
}

struct Counter {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    sequence: u64,
    owned: Arc<Owned>,
}

#[async_trait]
impl Component for Counter {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn initialize(&mut self, _: &InitializeContext) -> anyhow::Result<()> {
        Ok(())
    }
    /// Numbers on from the graph's floor, as a recreated component must.
    async fn start(&mut self, context: &StartContext) -> anyhow::Result<()> {
        if let Some(floor) = context.output_sequence_floors().get(&port("out")) {
            self.sequence = self.sequence.max(*floor);
        }
        Ok(())
    }
    async fn pause(&mut self, _: &PauseContext) -> anyhow::Result<()> {
        Ok(())
    }
    async fn resume(&mut self, _: &ResumeContext) -> anyhow::Result<()> {
        Ok(())
    }
    async fn stop(&mut self, _: &StopContext) -> anyhow::Result<()> {
        Ok(())
    }
    /// An erasing disposal erases the count it keeps by its ID.
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        self.owned
            .disposals
            .lock()
            .expect("disposals")
            .push((context.reason(), context.intent()));
        if context.erases_owned_state() {
            self.owned
                .counts
                .lock()
                .expect("counts")
                .remove(self.descriptor.id());
        }
        Ok(())
    }
}

#[async_trait]
impl ContinuousModel for Counter {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let count = {
            let mut counts = self.owned.counts.lock().expect("counts");
            let count = counts.entry(self.descriptor.id().clone()).or_default();
            *count += 1;
            *count
        };
        self.sequence += 1;
        let mut properties = ElementPropertyMap::new();
        properties.insert("count", ElementValue::Integer(count));
        properties.insert(
            "read",
            ElementValue::Integer(input.envelope.system().sequence() as i64),
        );
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("counter", &self.sequence.to_string()),
                labels: Arc::from([Arc::from("Count")]),
                effective_from: self.sequence,
            },
            properties,
        };
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope: GraphChangeCodec::encode_change(
                SourceChange::Insert { element },
                self.stream.clone(),
                self.sequence,
                None,
            )?,
        }])
    }
}

/// One output of the counter, as its subscriber receives it.
#[derive(Debug, PartialEq, Eq)]
struct Received {
    sequence: u64,
    count: i64,
    read: i64,
}

async fn received(output: &mut mpsc::Receiver<InputEnvelope>) -> anyhow::Result<Received> {
    let input = tokio::time::timeout(Duration::from_secs(10), output.recv())
        .await
        .context("the reaction received nothing")?
        .context("the reaction closed")?;
    let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
    let Some(SourceChange::Insert {
        element: Element::Node { properties, .. },
    }) = changes.first()
    else {
        anyhow::bail!("the counter sends one node: {changes:?}");
    };
    let integer = |key: &str| match properties.get(key) {
        Some(ElementValue::Integer(value)) => Ok(*value),
        other => Err(anyhow::anyhow!("`{key}` is {other:?}")),
    };
    Ok(Received {
        sequence: input.envelope.system().sequence(),
        count: integer("count")?,
        read: integer("read")?,
    })
}

async fn send(application: &Application, key: &str) -> anyhow::Result<()> {
    Ok(application
        .input("feed")
        .send_node_insert(key.to_owned(), vec!["Row"], ElementPropertyMap::new())
        .await?)
}

/// Waits until the instance has converged on its current revision.
async fn converged(core: &DrasiLib) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if core.reconcile_desired_state().await?.converged() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("the instance did not converge")?
}

async fn instance(
    application: &Application,
    factory: Arc<CounterFactory>,
) -> anyhow::Result<DrasiLib> {
    let mut factories = FactoryRegistry::default();
    factories.register(factory)?;
    let builder = DrasiLib::builder()
        .with_component_factories(factories)
        .with_management_resources(Arc::new(definition::host_resources()))
        .with_definition_yaml(graph(1));
    let core = application
        .reaction(application.source(builder, "feed"), "out")
        .build()
        .await?;
    core.start().await?;
    for name in ["feed", "counter", "out"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    Ok(core)
}

/// The plan of the counter's update in `change`, as `mode/data`.
fn counter_plan(change: &drasi_contracts::configuration_change::ConfigurationChange) -> String {
    change
        .operations
        .iter()
        .find_map(|operation| match operation {
            ConfigurationOperation::Updated {
                after: ChangeRecord::Component(record),
                plan: Some(plan),
                ..
            } if record.name == "counter" => Some(format!("{:?}/{:?}", plan.mode, plan.data)),
            _ => None,
        })
        .unwrap_or_default()
}

/// A counter keeps its count by its component ID and cannot rebuild it.
/// A change of its state setting is planned as a reset, which the preview
/// shows; applied, it erases the count, so the counter starts from none of
/// it, while its subscriber follows its output numbering on without a
/// duplicate or a gap and the counter reads its input on from where it was.
#[tokio::test]
async fn a_reset_erases_the_components_own_state_and_its_reader_follows_on() -> anyhow::Result<()> {
    let application = Application::default();
    let owned = Arc::new(Owned::default());
    let core = instance(&application, CounterFactory::new(false, owned.clone())).await?;
    let counter = id(&core, "counter");
    let mut output = application.output("out");
    for key in ["a", "b", "c"] {
        send(&application, key).await?;
    }
    let mut before = Vec::new();
    for _ in 0..3 {
        before.push(received(&mut output).await?);
    }
    assert_eq!(
        before.iter().map(|each| each.count).collect::<Vec<_>>(),
        [1, 2, 3]
    );

    let changed = GraphDefinition::from_yaml(&graph(2))?;
    let preview = core
        .preview_definition(&changed, &ApplyOptions::default())
        .await?;
    assert_eq!(counter_plan(&preview), "Recreate/Reset");
    let outcome = core
        .apply_definition(&changed, ApplyOptions::default())
        .await?;
    assert_eq!(counter_plan(&outcome.change), "Recreate/Reset");
    converged(&core).await?;
    assert_eq!(
        id(&core, "counter"),
        counter,
        "a reset keeps the component's ID"
    );
    assert_eq!(
        *owned.disposals.lock().expect("disposals"),
        [(DisposeReason::Replacement, StateIntent::Erase)],
        "the replaced object erases what it owns"
    );
    core.component_by_name(&ComponentName::try_new("counter")?)?
        .wait_started()
        .await?;

    for key in ["d", "e"] {
        send(&application, key).await?;
    }
    let after = [received(&mut output).await?, received(&mut output).await?];
    assert_eq!(
        after.iter().map(|each| each.count).collect::<Vec<_>>(),
        [1, 2],
        "the counter starts from none of its own state"
    );
    let sequences: Vec<u64> = before
        .iter()
        .chain(&after)
        .map(|each| each.sequence)
        .collect();
    assert!(
        sequences.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the subscriber follows the counter's numbering on, without a duplicate or a gap: {sequences:?}"
    );
    let reads: Vec<i64> = before.iter().chain(&after).map(|each| each.read).collect();
    assert!(
        reads.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the counter reads its input on from where it was: {reads:?}"
    );
    core.shutdown().await?;
    Ok(())
}

/// A kind that rebuilds its state is not reset this way: the factory gets
/// the reset and carries it out itself, and its replaced object keeps what
/// it owns.
#[tokio::test]
async fn a_kind_that_rebuilds_its_state_keeps_it_through_its_replacement() -> anyhow::Result<()> {
    let application = Application::default();
    let owned = Arc::new(Owned::default());
    let core = instance(&application, CounterFactory::new(true, owned.clone())).await?;
    let mut output = application.output("out");
    send(&application, "a").await?;
    assert_eq!(received(&mut output).await?.count, 1);
    let outcome = core
        .apply_definition(
            &GraphDefinition::from_yaml(&graph(2))?,
            ApplyOptions::default(),
        )
        .await?;
    assert_eq!(counter_plan(&outcome.change), "Recreate/Reset");
    converged(&core).await?;
    assert_eq!(
        *owned.disposals.lock().expect("disposals"),
        [(DisposeReason::Replacement, StateIntent::Preserve)]
    );
    core.component_by_name(&ComponentName::try_new("counter")?)?
        .wait_started()
        .await?;
    send(&application, "b").await?;
    assert_eq!(received(&mut output).await?.count, 2);
    core.shutdown().await?;
    Ok(())
}

/// A reset applied while the instance is stopped erases the component's own
/// state too: after the start it counts from none of it, and its subscriber
/// follows its numbering on.
#[tokio::test]
async fn a_reset_of_a_stopped_instance_erases_the_state_before_the_start() -> anyhow::Result<()> {
    let application = Application::default();
    let owned = Arc::new(Owned::default());
    let core = instance(&application, CounterFactory::new(false, owned.clone())).await?;
    let mut output = application.output("out");
    for key in ["a", "b"] {
        send(&application, key).await?;
    }
    let before = [received(&mut output).await?, received(&mut output).await?];
    core.stop().await?;
    let outcome = core
        .apply_definition(
            &GraphDefinition::from_yaml(&graph(2))?,
            ApplyOptions::default(),
        )
        .await?;
    assert_eq!(counter_plan(&outcome.change), "Recreate/Reset");
    converged(&core).await?;
    core.start().await?;
    for name in ["feed", "counter", "out"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    assert!(
        owned
            .disposals
            .lock()
            .expect("disposals")
            .contains(&(DisposeReason::Replacement, StateIntent::Erase)),
        "{:?}",
        owned.disposals.lock().expect("disposals")
    );
    send(&application, "c").await?;
    let after = received(&mut output).await?;
    assert_eq!(
        after.count, 1,
        "the counter starts from none of its own state"
    );
    assert_eq!(after.sequence, before[1].sequence + 1);
    assert_eq!(after.read, before[1].read + 1);
    core.shutdown().await?;
    Ok(())
}
