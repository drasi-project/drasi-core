// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_config_store_redb::{ConfigurationStoreOptions, RedbConfigurationStore};
use drasi_contracts::configuration_change::ConfigurationChange;
use drasi_lib::{graph::*, management::*, DrasiLib};
use serde_json::{json, Value};

/// The first change of an instance, to `desired`, as request `request`.
fn first_change(request: &str, desired: &DesiredInstance) -> Result<Option<ConfigurationChange>> {
    Ok(configuration_change(
        &CommittedConfiguration::default(),
        desired,
        request,
        &[],
        Vec::new(),
    )?)
}

/// A source fed by the test, whose transport sequence continues across
/// reopenings as a durable source's would: it provides `restartableOutput`,
/// so a persistent query may read it (5.5, M1.a).
struct FedInput {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    receiver: tokio::sync::mpsc::Receiver<i64>,
    sequence: Arc<std::sync::atomic::AtomicU64>,
    /// Each change happens at the wall-clock time it is read, rather than at
    /// its sequence.
    timed: bool,
}

#[async_trait]
impl Component for FedInput {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceClaims::new().providing(drasi_lib::graph::Claim::output(
            drasi_lib::graph::Capability::RestartableOutput,
            PortId::try_new("out").expect("port"),
        ))
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for FedInput {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let Some(value) = self.receiver.recv().await else {
            return Ok(None);
        };
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        let effective_from = if self.timed {
            u64::try_from(chrono::Utc::now().timestamp_millis())?
        } else {
            sequence
        };
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new(
                        "source",
                        &value.to_string(),
                    ),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from,
                },
                properties: drasi_core::models::ElementPropertyMap::from(json!({"value": value})),
            },
        };
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_changes(
                std::slice::from_ref(&change),
                self.stream.clone(),
                sequence,
                None,
            )?,
        }))
    }
}

struct FedInputFactory {
    descriptor: FactoryDescriptor,
    sender: std::sync::Mutex<Option<tokio::sync::mpsc::Sender<i64>>>,
    sequence: Arc<std::sync::atomic::AtomicU64>,
    timed: bool,
}

impl FedInputFactory {
    fn new() -> Result<Self> {
        Self::of_kind("test.source/durable-query-input", BTreeMap::new())
    }

    /// An input whose changes happen at the wall-clock time they are read.
    fn timed() -> Result<Self> {
        Ok(Self {
            timed: true,
            ..Self::new()?
        })
    }

    /// An input that keeps state in its store: its `state` slot binds it.
    fn stateful() -> Result<Self> {
        Self::of_kind(
            "test.source/stateful-input",
            BTreeMap::from([(
                Arc::from("state"),
                ResourceRequirement {
                    purpose: ResourcePurpose::StateStore,
                    minimum: 1,
                    maximum: Some(1),
                    concrete_type: None,
                },
            )]),
        )
    }

    fn of_kind(kind: &str, dependencies: BTreeMap<Arc<str>, ResourceRequirement>) -> Result<Self> {
        Ok(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(kind, "1")?,
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies,
            },
            sender: std::sync::Mutex::new(None),
            sequence: Arc::default(),
            timed: false,
        })
    }

    async fn send(&self, value: i64) -> Result<()> {
        let sender = self
            .sender
            .lock()
            .expect("sender")
            .clone()
            .ok_or_else(|| anyhow::anyhow!("the input was not built"))?;
        sender
            .send(value)
            .await
            .map_err(|_| anyhow::anyhow!("the input closed"))
    }
}

#[async_trait]
impl ComponentFactory for FedInputFactory {
    /// The factory keeps the input's sequence across rebuilds in this
    /// process, so a subscriber that kept its position after a restart gets
    /// exactly what follows it (`restartableOutput`).
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        Ok(
            drasi_lib::graph::InstanceDeclaration::undeclared().providing_on_outputs(
                &context.specification.descriptor,
                drasi_lib::graph::Capability::RestartableOutput,
            ),
        )
    }
    fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
        drasi_lib::graph::KindCapabilities::new().with_provides(
            drasi_lib::graph::Claim::any_output(drasi_lib::graph::Capability::RestartableOutput),
        )
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        _configuration: ConfigurationValue,
    ) -> Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            role: ComponentRole::Source,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        })
    }
    fn validate(&self, specification: &ComponentSpecification) -> Result<()> {
        anyhow::ensure!(
            specification.descriptor.ports().len() == 1,
            "expected one query input"
        );
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        *self.sender.lock().expect("sender") = Some(sender);
        let stream = StreamId::try_new(format!("{}/out", context.component_id))
            .map_err(ComponentCreationError::terminal)?;
        Ok(ConstructedComponent::source(Box::new(FedInput {
            descriptor: context.specification.descriptor.clone(),
            stream,
            receiver,
            sequence: self.sequence.clone(),
            timed: self.timed,
        })))
    }
}

/// A query on a durable store reading a source, and a reaction reading the
/// query.
const DURABLE_QUERY: &str = r#"
version: 1
instance: {id: durable-query-update}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  source: {kind: test.source/durable-query-input}
continuousModels:
  query:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config: {query: "MATCH (n:Item) RETURN n.value AS value"}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [query]}
"#;

/// The inputs of each reaction the application builds.
type Outputs = Arc<std::sync::Mutex<Vec<tokio::sync::mpsc::Receiver<InputEnvelope>>>>;

/// The query's output (identity, generation, sequence) for the next change
/// the reaction receives that carries a result.
async fn next_output(
    output: &mut tokio::sync::mpsc::Receiver<InputEnvelope>,
) -> Result<(QueryRecoveryIdentity, u64, u64)> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let input = output
                .recv()
                .await
                .ok_or_else(|| anyhow::anyhow!("the reaction closed"))?;
            let envelope = &input.envelope;
            if QueryChangeCodec::is_progress_only(envelope)
                || QueryChangeCodec::is_snapshot(envelope)
                || QueryChangeCodec::to_query_result(envelope)?
                    .results
                    .is_empty()
            {
                continue;
            }
            return Ok((
                QueryRecoveryIdentity::from_envelope(envelope)?,
                QueryChangeCodec::query_generation(envelope)?,
                QueryChangeCodec::query_sequence(envelope)?,
            ));
        }
    })
    .await?
}

/// A semantic change of a durable query, which its plugin plans as a reset,
/// applies through the generic path while the instance runs and while it is
/// stopped; a reopened instance continues the reset query's output without
/// resetting it again.
#[tokio::test]
async fn durable_query_semantic_update_completes_and_reopens_without_repeating_reset() -> Result<()>
{
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [27; 32],
    )?);
    let input = Arc::new(FedInputFactory::new()?);
    let open = |outputs: &Outputs| -> Result<drasi_lib::DrasiLibBuilder> {
        let mut factories = lib_integration_tests::query_registry();
        factories.register(input.clone())?;
        let mut plugins = drasi_host_sdk::PluginRegistry::new();
        plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_state_store_rocksdb::provider::plugin()?,
        )?)?;
        let resources = drasi_host_sdk::management::HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_storage_root(directory.path());
        let outputs = outputs.clone();
        Ok(DrasiLib::builder()
            .with_component_factories(factories)
            .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_configuration_store(store.clone())
            .with_application_component(
                "watch",
                move |context: drasi_lib::application::ApplicationContext| {
                    let (reaction, receiver) =
                        drasi_lib::application::ApplicationReaction::channel_for(
                            &context,
                            std::num::NonZeroUsize::new(64).expect("capacity"),
                        )?;
                    outputs.lock().expect("outputs").push(receiver);
                    Ok(ConstructedComponent::reaction(Box::new(reaction)))
                },
            )
            .with_definition_yaml(DURABLE_QUERY))
    };
    let started = |core: &DrasiLib| {
        let core = core.clone();
        async move {
            for name in ["source", "query", "watch"] {
                core.graph_control()?
                    .component_handle_by_name(&component_name(name))?
                    .wait_started()
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        }
    };
    let settled = |core: &DrasiLib| {
        let core = core.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let status = core.reconcile_desired_state().await?;
                    if status.error.is_none()
                        && status.applied
                        && core.configuration()?.pending_updates.is_empty()
                    {
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await?
        }
    };
    let with_query = |query: &str| {
        <drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(
            &DURABLE_QUERY.replace("MATCH (n:Item) RETURN n.value AS value", query),
        )
        .expect("a definition")
    };
    let planned = |change: &ConfigurationChange| {
        change
            .operations
            .iter()
            .find_map(|operation| match operation {
                drasi_contracts::configuration_change::ConfigurationOperation::Updated {
                    plan: Some(plan),
                    ..
                } => Some(plan.data),
                _ => None,
            })
    };
    let outputs = Outputs::default();
    let core = open(&outputs)?.build().await?;
    core.start().await?;
    started(&core).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    input.send(2).await?;
    let (seeded, seeded_generation, _) = next_output(&mut output).await?;

    // While the instance runs.
    let outcome = core
        .apply(with_query(
            "MATCH (n:Item) WHERE n.value > 1 RETURN n.value AS value",
        ))
        .await?;
    assert!(
        planned(&outcome.change).is_some_and(|data| data != ComponentUpdateData::Preserve),
        "the plugin plans a semantic change as a reset: {:?}",
        outcome.change
    );
    settled(&core).await?;
    started(&core).await?;
    input.send(3).await?;
    let (reset, reset_generation, reset_sequence) = next_output(&mut output).await?;
    assert_ne!(reset.configuration_hash(), seeded.configuration_hash());
    assert!(reset_generation > seeded_generation);
    core.shutdown().await.result?;
    drop(output);

    // A reopened instance continues the reset output.
    let reopened = open(&outputs)?.build().await?;
    assert!(reopened.configuration()?.pending_updates.is_empty());
    reopened.start().await?;
    started(&reopened).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    input.send(4).await?;
    let (recovered, recovered_generation, recovered_sequence) = next_output(&mut output).await?;
    assert_eq!(recovered.configuration_hash(), reset.configuration_hash());
    assert_eq!(recovered_generation, reset_generation);
    assert_eq!(recovered_sequence, reset_sequence + 1);
    reopened.shutdown().await.result?;
    drop(output);

    // While the instance is stopped.
    let stopped = open(&outputs)?.build().await?;
    let outcome = stopped
        .apply(with_query(
            "MATCH (n:Item) WHERE n.value > 2 RETURN n.value AS value",
        ))
        .await?;
    assert!(planned(&outcome.change).is_some_and(|data| data != ComponentUpdateData::Preserve));
    settled(&stopped).await?;
    stopped.start().await?;
    started(&stopped).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    input.send(5).await?;
    let (again, again_generation, _) = next_output(&mut output).await?;
    assert_ne!(again.configuration_hash(), recovered.configuration_hash());
    assert!(again_generation > recovered_generation);
    stopped.shutdown().await.result?;
    Ok(())
}

/// The `held` value of the next result the reaction receives.
async fn next_held(output: &mut tokio::sync::mpsc::Receiver<InputEnvelope>) -> Result<Value> {
    loop {
        let input = output
            .recv()
            .await
            .ok_or_else(|| anyhow::anyhow!("the reaction closed"))?;
        let envelope = &input.envelope;
        if QueryChangeCodec::is_progress_only(envelope) || QueryChangeCodec::is_snapshot(envelope) {
            continue;
        }
        match QueryChangeCodec::to_query_result(envelope)?
            .results
            .into_iter()
            .next()
        {
            None => continue,
            Some(
                drasi_lib::channels::ResultDiff::Add { data, .. }
                | drasi_lib::channels::ResultDiff::Update { after: data, .. },
            ) => return Ok(data["held"].clone()),
            Some(other) => anyhow::bail!("unexpected result: {other:?}"),
        }
    }
}

/// A query on a durable store holding each item for four seconds, reading
/// another durable query.
const DURABLE_CHAINED_WAIT: &str = r#"
version: 1
instance: {id: durable-chained-wait}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  source: {kind: test.source/durable-query-input}
continuousModels:
  items:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config:
      query: "MATCH (n:Item) RETURN n.value AS value"
      result: {label: Held}
  query:
    kind: drasi.continuous-model/query
    stateStore: main
    inputs: [items]
    config: {query: "MATCH (n:Held) RETURN n.value AS value, drasi.trueFor(n.value > 0, duration({milliseconds: 4000})) AS held"}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [query]}
"#;

/// A durable query's pending `trueFor` wait survives a restart of its
/// instance: the wait ends at the deadline set before the restart, not one
/// counted again from the restart (spec 7.2: a restart keeps a component's
/// state).
#[tokio::test]
async fn a_durable_query_keeps_its_pending_wait_across_a_restart() -> Result<()> {
    keeps_pending_wait(
        &DURABLE_QUERY.replace(
            "MATCH (n:Item) RETURN n.value AS value",
            "MATCH (n:Item) RETURN n.value AS value, drasi.trueFor(n.value > 0, duration({milliseconds: 4000})) AS held",
        ),
        &["source", "query", "watch"],
    )
    .await
}

/// As above, for a query reading another durable query, as the Curbside
/// Pickup tutorial's `delay` query reads `pickup-state`.
#[tokio::test]
async fn a_durable_query_of_a_query_keeps_its_pending_wait_across_a_restart() -> Result<()> {
    keeps_pending_wait(DURABLE_CHAINED_WAIT, &["source", "items", "query", "watch"]).await
}

async fn keeps_pending_wait(definition: &str, names: &[&str]) -> Result<()> {
    const HOLD: Duration = Duration::from_millis(4000);
    const DOWN: Duration = Duration::from_millis(2000);
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [29; 32],
    )?);
    let input = Arc::new(FedInputFactory::timed()?);
    let definition = definition.to_owned();
    let open = |outputs: &Outputs| -> Result<drasi_lib::DrasiLibBuilder> {
        let mut factories = lib_integration_tests::query_registry();
        factories.register(input.clone())?;
        let mut plugins = drasi_host_sdk::PluginRegistry::new();
        plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_state_store_rocksdb::provider::plugin()?,
        )?)?;
        let resources = drasi_host_sdk::management::HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_storage_root(directory.path());
        let outputs = outputs.clone();
        Ok(DrasiLib::builder()
            .with_component_factories(factories)
            .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_configuration_store(store.clone())
            .with_application_component(
                "watch",
                move |context: drasi_lib::application::ApplicationContext| {
                    let (reaction, receiver) =
                        drasi_lib::application::ApplicationReaction::channel_for(
                            &context,
                            std::num::NonZeroUsize::new(64).expect("capacity"),
                        )?;
                    outputs.lock().expect("outputs").push(receiver);
                    Ok(ConstructedComponent::reaction(Box::new(reaction)))
                },
            )
            .with_definition_yaml(definition.clone()))
    };
    let started = |core: &DrasiLib| {
        let core = core.clone();
        async move {
            for name in names {
                core.graph_control()?
                    .component_handle_by_name(&component_name(name))?
                    .wait_started()
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        }
    };
    let outputs = Outputs::default();
    let core = open(&outputs)?.build().await?;
    core.start().await?;
    started(&core).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    let inserted = std::time::Instant::now();
    input.send(1).await?;
    let held = tokio::time::timeout(Duration::from_secs(15), next_held(&mut output)).await??;
    assert_ne!(held, json!(true), "the wait has begun");
    core.shutdown().await.result?;
    drop(output);
    tokio::time::sleep(DOWN).await;

    let reopened = open(&outputs)?.build().await?;
    reopened.start().await?;
    started(&reopened).await?;
    let restarted = std::time::Instant::now();
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    let held = tokio::time::timeout(Duration::from_secs(15), next_held(&mut output)).await??;
    assert_eq!(held, json!(true));
    let waited = inserted.elapsed();
    assert!(
        waited >= HOLD - Duration::from_millis(50),
        "held after {waited:?}"
    );
    assert!(
        restarted.elapsed() < HOLD - Duration::from_millis(500),
        "the wait ended {:?} after the restart and {waited:?} after the change: it was counted again from the restart",
        restarted.elapsed()
    );
    reopened.shutdown().await.result?;
    Ok(())
}

/// A durable query read by another durable query, with a second store to
/// move it to.
const DURABLE_QUERY_OF_A_QUERY: &str = r#"
version: 1
instance: {id: durable-query-new-store}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
  other: {kind: drasi.state-store/rocksdb, config: {path: other}}
sources:
  source: {kind: test.source/durable-query-input}
continuousModels:
  items:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config:
      query: "MATCH (n:Item) RETURN n.value AS value"
      result: {label: Held}
  query:
    kind: drasi.continuous-model/query
    stateStore: main
    inputs: [items]
    config: {query: "MATCH (n:Held) RETURN n.value AS value"}
reactions:
  seen: {kind: drasi.reaction/application, completion: accepted, inputs: [items]}
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [query]}
"#;

/// The incarnation and sequence of the next result change on `output`, and
/// its added value.
async fn next_numbered(
    output: &mut tokio::sync::mpsc::Receiver<InputEnvelope>,
) -> Result<(u64, u64, Value)> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let input = output
                .recv()
                .await
                .ok_or_else(|| anyhow::anyhow!("the reaction closed"))?;
            let envelope = &input.envelope;
            if QueryChangeCodec::is_progress_only(envelope)
                || QueryChangeCodec::is_snapshot(envelope)
            {
                continue;
            }
            let Some(drasi_lib::channels::ResultDiff::Add { data, .. }) =
                QueryChangeCodec::to_query_result(envelope)?
                    .results
                    .into_iter()
                    .next()
            else {
                continue;
            };
            let producer = GraphProducerProgress::from_query_envelope(envelope)?
                .context("a query output carries its producer marker")?;
            return Ok((
                producer.identity().incarnation(),
                QueryChangeCodec::query_sequence(envelope)?,
                data["value"].clone(),
            ));
        }
    })
    .await?
}

/// A durable query moved to a new store loses its state, so it begins a new
/// numbering at a new, higher incarnation that the graph assigns. Its
/// durable subscriber is rebuilt with it, so it takes the query's restarted
/// numbering as new output rather than as repeats of what it already read.
#[tokio::test]
async fn a_durable_query_on_a_new_store_takes_a_higher_incarnation_and_rebuilds_its_subscribers(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [31; 32],
    )?);
    let input = Arc::new(FedInputFactory::new()?);
    let seen = Outputs::default();
    let watched = Outputs::default();
    let mut factories = lib_integration_tests::query_registry();
    factories.register(input.clone())?;
    let mut plugins = drasi_host_sdk::PluginRegistry::new();
    plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.path());
    let reaction = |outputs: &Outputs| {
        let outputs = outputs.clone();
        move |context: drasi_lib::application::ApplicationContext| {
            let (reaction, receiver) = drasi_lib::application::ApplicationReaction::channel_for(
                &context,
                std::num::NonZeroUsize::new(64).expect("capacity"),
            )?;
            outputs.lock().expect("outputs").push(receiver);
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        }
    };
    let core = DrasiLib::builder()
        .with_component_factories(factories)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(store)
        .with_application_component("seen", reaction(&seen))
        .with_application_component("watch", reaction(&watched))
        .with_definition_yaml(DURABLE_QUERY_OF_A_QUERY)
        .build()
        .await?;
    let started = || async {
        for name in ["source", "items", "query", "seen", "watch"] {
            tokio::time::timeout(
                Duration::from_secs(15),
                core.graph_control()?
                    .component_handle_by_name(&component_name(name))?
                    .wait_started(),
            )
            .await??;
        }
        Ok::<_, anyhow::Error>(())
    };
    let latest = |outputs: &Outputs| outputs.lock().expect("outputs").pop().expect("reaction");
    core.start().await?;
    started().await?;
    let mut items = latest(&seen);
    let mut query = latest(&watched);
    let mut first = None;
    for value in 1..=3 {
        input.send(value).await?;
        let (incarnation, sequence, added) = next_numbered(&mut items).await?;
        assert_eq!(added, json!(value));
        assert!(first.is_none_or(|first| first == incarnation));
        first = Some(incarnation);
        assert_eq!(next_numbered(&mut query).await?.2, json!(value));
        assert_eq!(sequence, u64::try_from(value)?);
    }
    let first = first.context("the query numbered its output")?;

    let outcome = core
        .apply(<drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(
                &DURABLE_QUERY_OF_A_QUERY.replace(
                    "    stateStore: main\n    bootstrap: none",
                    "    stateStore: other\n    bootstrap: none",
                ),
            )?)
        .await?;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status = core.reconcile_desired_state().await?;
            if status.error.is_none()
                && status.applied
                && core.configuration()?.pending_updates.is_empty()
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("the move did not settle: {:?}", outcome.change))??;
    started().await?;
    // A reaction recreated by the change hands over a new receiver.
    if let Some(receiver) = seen.lock().expect("outputs").pop() {
        items = receiver;
    }
    if let Some(receiver) = watched.lock().expect("outputs").pop() {
        query = receiver;
    }

    // The moved query's state is gone: it numbers again from the start, at
    // an incarnation above the one its output had.
    input.send(4).await?;
    let (incarnation, sequence, added) = next_numbered(&mut items).await?;
    assert_eq!(added, json!(4));
    assert!(
        incarnation > first,
        "the moved query kept incarnation {first} for a new numbering ({incarnation})"
    );
    assert!(
        sequence <= 3,
        "the moved query kept its numbering ({sequence})"
    );
    // Its rebuilt subscriber takes that numbering as new output.
    assert_eq!(next_numbered(&mut query).await?.2, json!(4));
    core.shutdown().await.result?;
    Ok(())
}

/// Directives and values made permanent on a durable configuration store:
/// each directive runs once and its completion is recorded, and a reopened
/// instance has nothing pending.
#[tokio::test]
async fn directives_and_permanent_values_on_a_durable_store() -> Result<()> {
    use drasi_contracts::configuration_change::{ChangeDirective, Directive};
    use drasi_lib::management::{ApplyOptions, PermanentValues};
    const GRAPH: &str = r#"
version: 1
instance: {id: durable-directives}
parameters:
  LIMIT: {default: 1}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  source: {kind: test.source/durable-query-input}
  spare: {kind: drasi.source/application}
continuousModels:
  query:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config: {query: "MATCH (n:Item) WHERE n.value > ${param:LIMIT} RETURN n.value AS value"}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [query]}
"#;
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [29; 32],
    )?);
    let input = Arc::new(FedInputFactory::new()?);
    let built = Arc::new(AtomicUsize::new(0));
    // The program supplies `spare` while the configuration declares it.
    let open = |spare: bool| -> Result<drasi_lib::DrasiLibBuilder> {
        let mut factories = lib_integration_tests::query_registry();
        factories.register(input.clone())?;
        let mut plugins = drasi_host_sdk::PluginRegistry::new();
        plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_state_store_rocksdb::provider::plugin()?,
        )?)?;
        let resources = drasi_host_sdk::management::HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_storage_root(directory.path());
        let built = built.clone();
        let outputs = Outputs::default();
        let builder = DrasiLib::builder()
            .with_component_factories(factories)
            .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_configuration_store(store.clone())
            .with_application_component(
                "watch",
                move |context: drasi_lib::application::ApplicationContext| {
                    built.fetch_add(1, Ordering::SeqCst);
                    let (reaction, receiver) =
                        drasi_lib::application::ApplicationReaction::channel_for(
                            &context,
                            std::num::NonZeroUsize::new(64).expect("capacity"),
                        )?;
                    outputs.lock().expect("outputs").push(receiver);
                    Ok(ConstructedComponent::reaction(Box::new(reaction)))
                },
            )
            .with_definition_yaml(GRAPH);
        if !spare {
            return Ok(builder);
        }
        let handles = Arc::new(std::sync::Mutex::new(Vec::new()));
        Ok(builder.with_application_component(
            "spare",
            move |context: drasi_lib::application::ApplicationContext| {
                let (source, handle) = drasi_lib::application::ApplicationSource::channel_for(
                    &context,
                    std::num::NonZeroUsize::new(8).expect("capacity"),
                )?;
                handles.lock().expect("handles").push(handle);
                Ok(ConstructedComponent::source(Box::new(source)))
            },
        ))
    };
    let settled = |core: &DrasiLib| {
        let core = core.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let status = core.reconcile_desired_state().await?;
                    let committed = core.configuration()?;
                    if status.converged() && committed.pending_directives.is_empty() {
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await?
        }
    };
    let core = open(true)?.build().await?;
    core.start().await?;
    settled(&core).await?;
    let seeded = core.configuration()?.revision;
    let watch = core
        .graph_control()?
        .component_handle_by_name(&component_name("watch"))?
        .id()
        .clone();
    let spare = core
        .graph_control()?
        .component_handle_by_name(&component_name("spare"))?
        .id()
        .clone();
    let before = built.load(Ordering::SeqCst);
    let mut definition = core
        .export_definition(drasi_lib::definition::ExportOptions::default())
        .await?;
    definition.sources.remove("spare");
    let outcome = core
        .apply(definition.clone())
        .options(ApplyOptions {
            directives: vec![Directive::Replace(vec!["watch".into()])],
            ..ApplyOptions::default()
        })
        .await?;
    assert_eq!(
        outcome.change.directives,
        [ChangeDirective::Replace(vec![watch])]
    );
    // Removing `spare` erases it: an operation of the change, not a directive.
    assert!(
        drasi_lib::management::journal::accepted_directives(&outcome.change)
            .iter()
            .any(|erasure| erasure.component_id == spare
                && erasure.action == drasi_lib::management::DirectiveAction::Erase)
    );
    settled(&core).await?;
    assert_eq!(built.load(Ordering::SeqCst), before + 1, "replaced once");
    let permanent = core
        .apply(Request::make_permanent(PermanentValues::Parameters(vec![
            "LIMIT".into(),
        ])))
        .await?;
    assert_eq!(permanent.receipt.revision, outcome.receipt.revision + 1);
    settled(&core).await?;
    core.shutdown().await.result?;

    let rebuilt = built.load(Ordering::SeqCst);
    let reopened = open(false)?.build().await?;
    let committed = reopened.configuration()?;
    assert!(committed.pending_directives.is_empty());
    assert!(committed.pending_updates.is_empty());
    assert!(committed.desired.parameters.is_empty());
    assert_eq!(
        reopened.configuration_changes(seeded).await?,
        [outcome.change, permanent.change]
    );
    reopened.start().await?;
    settled(&reopened).await?;
    assert_eq!(
        built.load(Ordering::SeqCst),
        rebuilt + 1,
        "a reopened instance builds `watch` once, and does not replace it again"
    );
    reopened.shutdown().await.result?;
    Ok(())
}

/// Two durable queries on one store, both reading one source, and a reaction
/// reading the first.
const TWO_QUERIES: &str = r#"
version: 1
instance: {id: durable-removal}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  source: {kind: test.source/durable-query-input}
continuousModels:
  kept:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config: {query: "MATCH (n:Item) RETURN n.value AS value"}
  gone:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config: {query: "MATCH (n:Item) RETURN n.value AS doubled"}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [kept]}
"#;

/// The query's next result rows the reaction receives, with their result
/// sequence.
async fn next_rows(
    output: &mut tokio::sync::mpsc::Receiver<InputEnvelope>,
) -> Result<(Vec<drasi_lib::query_results::ResultDiff>, u64)> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let input = output
                .recv()
                .await
                .ok_or_else(|| anyhow::anyhow!("the reaction closed"))?;
            let envelope = &input.envelope;
            if QueryChangeCodec::is_progress_only(envelope)
                || QueryChangeCodec::is_snapshot(envelope)
            {
                continue;
            }
            let result = QueryChangeCodec::to_query_result(envelope)?;
            if result.results.is_empty() {
                continue;
            }
            return Ok((result.results, QueryChangeCodec::query_sequence(envelope)?));
        }
    })
    .await?
}

/// How many input positions a durable query keeps in its store, read from
/// the RocksDB database of query `query` of graph `graph`, found below
/// `root`.
async fn stored_positions(
    root: &std::path::Path,
    graph: &str,
    query: &ComponentId,
) -> Result<usize> {
    positions_if_stored(root, graph, query)
        .await?
        .ok_or_else(|| anyhow::anyhow!("query {query} has no database below {root:?}"))
}

/// The positions `query` keeps below `root`; `None` when it keeps no
/// database there any more, as after orphan pruning removed it.
async fn positions_if_stored(
    root: &std::path::Path,
    graph: &str,
    query: &ComponentId,
) -> Result<Option<usize>> {
    use drasi_core::graph::StateStore;
    fn find(directory: &std::path::Path, suffix: &str) -> Option<std::path::PathBuf> {
        for entry in std::fs::read_dir(directory).ok()?.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if entry.file_name().to_string_lossy().ends_with(suffix) {
                return Some(path);
            }
            if let Some(found) = find(&path, suffix) {
                return Some(found);
            }
        }
        None
    }
    let Some(database) = find(root, &format!("_{query}")) else {
        return Ok(None);
    };
    let base = database
        .parent()
        .ok_or_else(|| anyhow::anyhow!("a database has a parent"))?;
    let databases = std::fs::read_dir(base)?.count();
    let provider = drasi_state_store_rocksdb::testing::provider(base);
    let bundle = provider.create_indexes(graph, query).await?;
    let checkpoints = bundle
        .checkpoint_store()
        .ok_or_else(|| anyhow::anyhow!("the store keeps checkpoints"))?;
    let positions = checkpoints
        .read_all_checkpoints()
        .await?
        .keys()
        .filter(|key| key.metadata_name().is_none())
        .count();
    anyhow::ensure!(
        std::fs::read_dir(base)?.count() == databases,
        "the query's own database was read"
    );
    Ok(Some(positions))
}

/// An instance of `yaml` ([`TWO_QUERIES`], or more) with its stores below
/// `directory`, its configuration in `store`, its source `input`, and the
/// reaction's inputs in `outputs`.
fn two_queries(
    yaml: &str,
    directory: &std::path::Path,
    store: Arc<dyn ConfigurationStore>,
    input: &Arc<FedInputFactory>,
    outputs: &Outputs,
) -> Result<drasi_lib::DrasiLibBuilder> {
    let mut factories = lib_integration_tests::query_registry();
    factories.register(input.clone())?;
    factories.register(Arc::new(FedInputFactory::stateful()?))?;
    let mut plugins = drasi_host_sdk::PluginRegistry::new();
    plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory);
    let outputs = outputs.clone();
    Ok(DrasiLib::builder()
        .with_component_factories(factories)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(store)
        .with_application_component(
            "watch",
            move |context: drasi_lib::application::ApplicationContext| {
                let (reaction, receiver) =
                    drasi_lib::application::ApplicationReaction::channel_for(
                        &context,
                        std::num::NonZeroUsize::new(64).expect("capacity"),
                    )?;
                outputs.lock().expect("outputs").push(receiver);
                Ok(ConstructedComponent::reaction(Box::new(reaction)))
            },
        )
        .with_definition_yaml(yaml))
}

/// Waits until `core` has applied its configuration with nothing pending.
async fn converged(core: &DrasiLib) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status = core.reconcile_desired_state().await?;
            let committed = core.configuration()?;
            if status.converged()
                && committed.pending_directives.is_empty()
                && committed.pending_updates.is_empty()
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

/// Starts `core` and waits for its components named `names`.
async fn start_all(core: &DrasiLib, names: &[&str]) -> Result<()> {
    core.start().await?;
    for name in names {
        core.graph_control()?
            .component_handle_by_name(&component_name(name))?
            .wait_started()
            .await?;
    }
    Ok(())
}

/// The row a query of [`TWO_QUERIES`] adds for input `value`.
fn added(rows: &[drasi_lib::query_results::ResultDiff], value: i64) -> bool {
    matches!(rows, [drasi_lib::query_results::ResultDiff::Add { data, .. }] if data == &json!({"value": value}))
}

/// [`TWO_QUERIES`] without `gone`.
fn without_gone() -> Result<drasi_lib::definition::GraphDefinition> {
    let mut definition: drasi_lib::definition::GraphDefinition =
        <drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(TWO_QUERIES)?;
    definition.continuous_models.remove("gone");
    Ok(definition)
}

/// Removing one durable query of a store, from a running instance and from
/// a stopped one, needs no directive and erases everything it holds; the
/// other query on the same store keeps processing without loss or
/// duplication. Its name added again is a new component with fresh state.
#[tokio::test]
async fn removing_a_durable_query_erases_everything_it_holds() -> Result<()> {
    for running in [true, false] {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(RedbConfigurationStore::new(
            directory.path().join("config.redb"),
            [31; 32],
        )?);
        let input = Arc::new(FedInputFactory::new()?);
        let outputs = Outputs::default();
        let core = two_queries(TWO_QUERIES, directory.path(), store, &input, &outputs)?
            .build()
            .await?;
        start_all(&core, &["source", "kept", "gone", "watch"]).await?;
        let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
        input.send(1).await?;
        let (rows, first) = next_rows(&mut output).await?;
        assert!(added(&rows, 1), "{rows:?}");
        let graph = core.configuration()?.desired.topology.graph_id;
        let gone = core
            .graph_control()?
            .component_handle_by_name(&component_name("gone"))?
            .id()
            .clone();

        if !running {
            core.stop().await?;
        }
        let outcome = core.apply(without_gone()?).await.context("the removal")?;
        assert!(outcome.change.directives.is_empty());
        converged(&core).await?;
        assert!(core
            .graph_control()?
            .component_handle_by_name(&component_name("gone"))
            .is_err());
        if !running {
            start_all(&core, &["source", "kept", "watch"]).await?;
        }
        input.send(2).await?;
        let (rows, second) = next_rows(&mut output).await?;
        assert!(added(&rows, 2), "{rows:?}");
        assert_eq!(
            second,
            first + 1,
            "the kept query loses and repeats nothing"
        );

        // The name added again is a new component.
        core.apply(<drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(TWO_QUERIES)?)
        .await
        .context("the addition")?;
        converged(&core).await?;
        let again = core
            .graph_control()?
            .component_handle_by_name(&component_name("gone"))?;
        assert_ne!(again.id(), &gone);
        again.wait_started().await?;
        input.send(3).await?;
        let (rows, third) = next_rows(&mut output).await?;
        assert!(added(&rows, 3), "{rows:?}");
        assert_eq!(third, second + 1);
        let again = again.id().clone();
        core.shutdown().await.result?;
        drop(output);

        assert_eq!(
            stored_positions(directory.path(), graph.as_str(), &gone).await?,
            0,
            "erased"
        );
        assert!(
            stored_positions(directory.path(), graph.as_str(), &again).await? > 0,
            "the new query keeps its own positions"
        );
    }
    Ok(())
}

/// Removing a durable query that reads its source through a durable `qos`
/// journal releases its read position: the journal holds nothing back for
/// it, so the source keeps writing past the journal's capacity and the
/// other subscriber receives every change.
#[tokio::test]
async fn removing_a_journal_reader_releases_its_cursor() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [31; 32],
    )?);
    let input = Arc::new(FedInputFactory::new()?);
    let outputs = Outputs::default();
    let journal = "inputs: [{from: source, pipe: {kind: qos, stateStore: main, capacity: 2}}]";
    let yaml = TWO_QUERIES.replace("inputs: [source]", journal);
    let core = two_queries(&yaml, directory.path(), store, &input, &outputs)?
        .build()
        .await?;
    start_all(&core, &["source", "kept", "gone", "watch"]).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    input.send(1).await?;
    let (_, first) = next_rows(&mut output).await?;
    let mut definition: drasi_lib::definition::GraphDefinition =
        <drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(&yaml)?;
    definition.continuous_models.remove("gone");
    core.apply(definition.clone())
        .await
        .context("the removal")?;
    converged(&core).await?;
    for (value, sequence) in (2..=6).zip(first + 1..) {
        input.send(value).await?;
        let (rows, received) = next_rows(&mut output).await?;
        assert!(added(&rows, value), "{rows:?}");
        assert_eq!(received, sequence);
    }
    core.shutdown().await.result?;
    Ok(())
}

/// `remove_component` of a component that owns nothing (a passive source
/// bound to the store) erases as a no-op, on a running instance, with no
/// directive; the queries on the same store keep processing.
#[tokio::test]
async fn remove_component_of_a_component_that_owns_nothing_is_a_no_op_erase() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [31; 32],
    )?);
    let input = Arc::new(FedInputFactory::new()?);
    let outputs = Outputs::default();
    let yaml = TWO_QUERIES.replace(
        "  source: {kind: test.source/durable-query-input}\n",
        "  source: {kind: test.source/durable-query-input}\n  spare: {kind: test.source/stateful-input, stateStore: main}\n",
    );
    let core = two_queries(&yaml, directory.path(), store, &input, &outputs)?
        .build()
        .await?;
    start_all(&core, &["source", "spare", "kept", "gone", "watch"]).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    input.send(1).await?;
    let (_, first) = next_rows(&mut output).await?;
    let receipt = core
        .remove_component("spare")
        .await
        .context("the removal")?
        .receipt;
    assert!(receipt
        .change
        .as_ref()
        .is_some_and(|change| change.directives.is_empty()));
    converged(&core).await?;
    assert!(core
        .graph_control()?
        .component_handle_by_name(&component_name("spare"))
        .is_err());
    assert!(core.configuration()?.pending_directives.is_empty());
    input.send(2).await?;
    let (rows, second) = next_rows(&mut output).await?;
    assert!(added(&rows, 2), "{rows:?}");
    assert_eq!(second, first + 1);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
#[ignore = "subprocess crash worker invoked by the removal crash test"]
async fn removal_crash_worker() -> Result<()> {
    let directory = std::path::PathBuf::from(
        std::env::var_os("DRASI_REMOVAL_CRASH_PATH").expect("worker path"),
    );
    let phase: usize = std::env::var("DRASI_REMOVAL_CRASH_PHASE")?.parse()?;
    let fault = Arc::new(AtomicUsize::new(0));
    let store = Arc::new(FaultStore {
        inner: Arc::new(RedbConfigurationStore::new(
            directory.join("config.redb"),
            [31; 32],
        )?),
        fault: fault.clone(),
    });
    let input = Arc::new(FedInputFactory::new()?);
    let outputs = Outputs::default();
    let core = two_queries(TWO_QUERIES, &directory, store, &input, &outputs)?
        .build()
        .await?;
    start_all(&core, &["source", "kept", "gone", "watch"]).await?;
    let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
    input.send(1).await?;
    next_rows(&mut output).await?;
    fault.store(phase, Ordering::SeqCst);
    core.apply(without_gone()?).await?;
    converged(&core).await?;
    anyhow::bail!("removal crash worker unexpectedly completed")
}

/// A process that crashes after accepting the removal of one durable query,
/// or after erasing it but before recording that, reopens with the erasure
/// pending and converges: the query's data is erased and the other query
/// continues its output.
#[test]
fn a_crash_during_a_durable_query_removal_converges_on_reopen() -> Result<()> {
    use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
    for (phase, code) in [(3, 71), (13, 73)] {
        let directory = tempfile::tempdir()?;
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .args([
                "--exact",
                "removal_crash_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("DRASI_REMOVAL_CRASH_PATH", directory.path())
            .env("DRASI_REMOVAL_CRASH_PHASE", phase.to_string());
        let result = command.output()?;
        assert_eq!(
            result.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let store = Arc::new(RedbConfigurationStore::new(
                    directory.path().join("config.redb"),
                    [31; 32],
                )?);
                let input = Arc::new(FedInputFactory::new()?);
                // The source continues after the positions the crashed
                // process stored.
                input.sequence.store(1_000, Ordering::SeqCst);
                let outputs = Outputs::default();
                let core = two_queries(TWO_QUERIES, directory.path(), store, &input, &outputs)?
                    .build()
                    .await?;
                let gone = core
                    .configuration_changes(0)
                    .await?
                    .iter()
                    .flat_map(|change| &change.operations)
                    .find_map(|operation| match operation {
                        ConfigurationOperation::Deleted {
                            before: ChangeRecord::Component(component),
                        } => Some(component.id.clone()),
                        _ => None,
                    })
                    .context("the removal is committed")?;
                let graph = core.configuration()?.desired.topology.graph_id;
                start_all(&core, &["source", "kept", "watch"]).await?;
                converged(&core).await?;
                assert!(core
                    .graph_control()?
                    .component_handle_by_name(&component_name("gone"))
                    .is_err());
                let mut output = outputs.lock().expect("outputs").pop().expect("reaction");
                input.send(2).await?;
                let (rows, _) = next_rows(&mut output).await?;
                assert!(added(&rows, 2), "{rows:?}");
                core.shutdown().await.result?;
                drop(output);
                // Erased on reopen; orphan pruning may since have removed
                // its emptied database too.
                assert!(
                    positions_if_stored(directory.path(), graph.as_str(), &gone)
                        .await?
                        .is_none_or(|positions| positions == 0),
                    "erased"
                );
                anyhow::Ok(())
            })?;
    }
    Ok(())
}

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

fn component_name(name: &str) -> ComponentName {
    ComponentName::try_new(name).expect("component name")
}

struct TestService {
    descriptor: ComponentDescriptor,
    config: Value,
    start_gate: Option<Arc<StartGate>>,
}

#[derive(Default)]
struct StartGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    starts: AtomicUsize,
}

#[async_trait]
impl Component for TestService {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<Value> {
        Ok(self.config.clone())
    }
    async fn start(&mut self, _context: &drasi_lib::graph::StartContext) -> Result<()> {
        if let Some(gate) = &self.start_gate {
            gate.starts.fetch_add(1, Ordering::SeqCst);
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        Ok(())
    }
    async fn stop(&mut self, _context: &drasi_lib::graph::StopContext) -> Result<()> {
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(&mut self, _: &drasi_lib::graph::DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }
}
#[async_trait]
impl Service for TestService {
    async fn run(&mut self) -> Result<()> {
        std::future::pending().await
    }
}

struct Factory {
    descriptor: FactoryDescriptor,
    created: Arc<AtomicUsize>,
    create_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    start_gate: Option<Arc<StartGate>>,
}

impl Factory {
    fn new(created: Arc<AtomicUsize>) -> Self {
        Self {
            created,
            create_gate: None,
            start_gate: None,
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test.service/managed", "1")
                    .expect("implementation"),
                role: ComponentRole::Service,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::new(),
                    allow_additional: true,
                },
                dependencies: BTreeMap::new(),
            },
        }
    }
}

#[async_trait]
impl ComponentFactory for Factory {
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        Ok(
            drasi_lib::graph::InstanceDeclaration::undeclared().with_fingerprints(
                Fingerprints::runtime_only(1, &serde_json::to_value(context.configuration)?),
            ),
        )
    }

    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, _: &ComponentSpecification) -> Result<()> {
        Ok(())
    }
    /// A service named by kind in a definition, with its `config` as its
    /// configuration.
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> Result<ComponentSpecification> {
        let configuration = match configuration {
            ConfigurationValue::Object(members) => members,
            ConfigurationValue::Literal(Value::Object(members)) => members
                .into_iter()
                .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
                .collect(),
            ConfigurationValue::Literal(Value::Null) => BTreeMap::new(),
            other => anyhow::bail!("a managed service's configuration is an object, not {other:?}"),
        };
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, Vec::new())?,
            role: ComponentRole::Service,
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
        if let Some((entered, release)) = &self.create_gate {
            entered.notify_one();
            release.notified().await;
        }
        self.created.fetch_add(1, Ordering::SeqCst);
        if std::env::var_os("DRASI_TEST_CRASH_DURING_CREATE").is_some() {
            std::process::exit(72);
        }
        if context.configuration().get("fail") == Some(&json!(true)) {
            return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                "deliberate constructor failure"
            )));
        }
        Ok(ConstructedComponent::service(Box::new(TestService {
            descriptor: context.specification.descriptor.clone(),
            config: serde_json::to_value(context.configuration()).expect("factory configuration"),
            start_gate: self.start_gate.clone(),
        })))
    }
}

fn registry(created: Arc<AtomicUsize>) -> FactoryRegistry {
    let mut factories = FactoryRegistry::standard();
    factories
        .register(Arc::new(Factory::new(created)))
        .expect("unique factory");
    factories
}

/// A definition of the services `names`, each made by the managed service
/// factory.
fn services(names: &[&str]) -> Result<drasi_lib::definition::GraphDefinition> {
    let mut yaml = String::from("version: 1\nservices:\n");
    for name in names {
        yaml.push_str(&format!(
            "  {name}: {{kind: test.service/managed, config: {{fail: false}}}}\n"
        ));
    }
    Ok(<drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(&yaml)?)
}

fn desired(values: &[(&str, u128, bool)]) -> DesiredInstance {
    let mut definition = Graph::empty("application")
        .expect("empty graph")
        .snapshot()
        .select(GraphSelection::All)
        .expect("complete topology");
    definition.components = values
        .iter()
        .map(|(name, id, fail)| {
            let descriptor = ComponentDescriptor::try_new(component_id(*id), Vec::new())
                .expect("service descriptor");
            DesiredComponent {
                name: component_name(name),
                descriptor: descriptor.clone(),
                role: ComponentRole::Service,
                completion: None,
                streams: BTreeMap::new(),
                lifecycle: LifecyclePolicy::default(),
                input_merge: InputMergePolicy::default(),
                construction: ComponentConstruction::Factory(ComponentSpecification {
                    descriptor,
                    role: ComponentRole::Service,
                    completion: None,
                    implementation: ImplementationIdentity::try_new("test.service/managed", "1")
                        .expect("implementation"),
                    configuration_version: 1,
                    configuration: [(Arc::from("fail"), ConfigurationValue::Literal(json!(fail)))]
                        .into(),
                    dependencies: BTreeMap::new(),
                }),
            }
        })
        .collect();
    definition.into()
}

async fn open(
    store: Arc<RedbConfigurationStore>,
    name: &str,
    count: Arc<AtomicUsize>,
) -> Result<DrasiLib> {
    Ok(lib_integration_tests::query_builder()
        .with_id(name)
        .with_component_factories(registry(count))
        .with_configuration_store(store)
        .build()
        .await?)
}

#[tokio::test]
async fn managed_housekeeping_preserves_nonexpiring_defaults_and_rejects_expired_changes_before_construction(
) -> Result<()> {
    for persistent in [false, true] {
        let directory = tempfile::tempdir()?;
        let count = Arc::new(AtomicUsize::new(0));
        let store = if persistent {
            Some(Arc::new(RedbConfigurationStore::new_with_options(
                directory.path().join("configuration.redb"),
                [44; 32],
                ConfigurationStoreOptions {
                    receipt_batch_capacity: std::num::NonZeroUsize::new(2),
                },
            )?))
        } else {
            None
        };
        let mut builder = lib_integration_tests::query_builder()
            .with_id("housekeeping")
            .with_component_factories(registry(count.clone()));
        if let Some(store) = &store {
            builder = builder.with_configuration_store(store.clone());
        }
        let core = builder.build().await?;
        // Requests sent without an ID get theirs from the store inside
        // DrasiLib; the outcome carries it, and this test checks its expiry.
        let first_outcome = core.apply(Request::replace(services(&["a"])?)).await?;
        core.settled(first_outcome.revision()).await?;
        let first = first_outcome.request_id().to_owned();
        let first_receipt = first_outcome.receipt;
        core.save_snapshot("first").await?;
        let second_outcome = core.apply(Request::replace(services(&["b"])?)).await?;
        core.settled(second_outcome.revision()).await?;
        let second_receipt = second_outcome.receipt;
        core.save_snapshot("second").await?;
        let page = core.snapshots().await?;
        assert_eq!(
            page,
            [
                ConfigurationSnapshotSummary {
                    name: "first".into(),
                    revision: first_receipt.revision
                },
                ConfigurationSnapshotSummary {
                    name: "second".into(),
                    revision: second_receipt.revision
                }
            ]
        );
        core.delete_snapshot("first").await?;
        assert!(matches!(
            core.snapshot("first").await,
            Err(drasi_lib::DrasiError::NotFound { .. })
        ));
        assert!(matches!(
            core.delete_snapshot("first").await,
            Err(drasi_lib::DrasiError::NotFound { .. })
        ));
        // The third request's ID starts a new batch of two and expires the
        // first's.
        let third_outcome = core.apply(Request::replace(services(&["c"])?)).await?;
        core.settled(third_outcome.revision()).await?;
        let third = third_outcome.request_id().to_owned();
        let third_receipt = third_outcome.receipt;
        if persistent {
            let before = count.load(Ordering::SeqCst);
            assert!(core.receipt(&first).await.is_err());
            assert!(core
                .apply(Request::replace(services(&["forbidden"])?))
                .request_id(first.clone())
                .await
                .is_err());
            assert_eq!(count.load(Ordering::SeqCst), before);
            assert_eq!(core.configuration()?.revision, third_receipt.revision);
        } else {
            assert_eq!(core.receipt(&first).await?, Some(first_receipt));
        }
        core.shutdown().await.result?;
        assert!(core.status().await.is_err());
        if let Some(store) = store {
            let restored = open(store, "housekeeping", count).await?;
            assert_eq!(restored.configuration()?.revision, third_receipt.revision);
            assert_eq!(restored.receipt(&third).await?, Some(third_receipt));
            assert!(restored.receipt(&first).await.is_err());
            assert!(matches!(
                restored.snapshot("first").await,
                Err(drasi_lib::DrasiError::NotFound { .. })
            ));
            assert_eq!(
                restored.snapshot("second").await?.revision,
                second_receipt.revision
            );
            restored.shutdown().await.result?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn persistence_is_optional_and_object_injection_remains_lightweight() -> Result<()> {
    let core = lib_integration_tests::query_builder().build().await?;
    let before = core.configuration()?;
    assert_eq!(before.revision, 0);
    assert_eq!(
        core.status().await?.persistence,
        drasi_lib::status::Persistence::Memory
    );
    assert!(core.settings().allow_external_component_ids);
    let descriptor = ComponentDescriptor::try_new(
        ComponentId::try_new("fa84ff1a-4350-5d0d-af4e-97a871e8afee")?,
        vec![],
    )?;
    let injected = lib_integration_tests::add_component(
        &core,
        ComponentAddition::new(
            drasi_lib::graph::ComponentName::try_new("fixture-addition-1")
                .expect("fixture component name"),
            ConstructedComponent::service(Box::new(TestService {
                descriptor,
                config: json!({}),
                start_gate: None,
            })),
        ),
    )
    .await?;
    injected.wait_created().await?;
    let accepted = core.configuration()?;
    assert_eq!(accepted.revision, before.revision + 1);
    assert_eq!(accepted.desired.topology.components.len(), 1);
    assert_eq!(
        accepted.desired.topology.components[0].descriptor.id(),
        injected.id()
    );
    assert!(matches!(
        &accepted.desired.topology.components[0].construction,
        ComponentConstruction::External { .. }
    ));
    let status = core.status().await?;
    assert_eq!(status.persistence, drasi_lib::status::Persistence::Memory);
    assert!(lib_integration_tests::converged(&core).await?, "{status:?}");
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn desired_diff_retains_healthy_instances_and_replaces_changed_or_removes_absent(
) -> Result<()> {
    let count = Arc::new(AtomicUsize::new(0));
    let core = lib_integration_tests::query_builder()
        .with_component_factories(registry(count.clone()))
        .build()
        .await?;
    let first = lib_integration_tests::apply_desired(
        &core,
        0,
        "first",
        desired(&[("a", 1, false), ("b", 2, false)]),
    )
    .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    let handle = core.graph_control()?;
    let before = handle.observed();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let repeated = lib_integration_tests::apply_desired(
        &core,
        0,
        "first",
        desired(&[("a", 1, false), ("b", 2, false)]),
    )
    .await?;
    assert_eq!(first, repeated);
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let second = lib_integration_tests::apply_desired(
        &core,
        first.revision,
        "second",
        desired(&[("a", 1, false), ("c", 3, false)]),
    )
    .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(
        handle.observed().components[&component_id(1)].generation,
        before.components[&component_id(1)].generation
    );
    assert!(!handle.observed().components.contains_key(&component_id(2)));
    assert!(
        lib_integration_tests::apply_desired(&core, 0, "stale", DesiredInstance::default())
            .await
            .is_err()
    );
    assert!(lib_integration_tests::apply_desired(
        &core,
        second.revision,
        "first",
        DesiredInstance::default()
    )
    .await
    .is_err());
    assert!(
        handle
            .set_lifecycle_policy(
                handle.desired_snapshot().revision,
                component_id(1),
                LifecyclePolicy { auto_start: false }
            )
            .await
            .is_err(),
        "raw management bypass rejected"
    );
    core.start().await?;
    core.stop().await?;
    lib_integration_tests::apply_desired(
        &core,
        second.revision,
        "remove-all",
        DesiredInstance::default(),
    )
    .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    let remaining = core.graph_control()?.desired_snapshot();
    assert!(remaining.nodes.is_empty());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn redb_recovers_every_declaration_and_isolates_instances_snapshots_and_receipts(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("definitions.redb");
    let count = Arc::new(AtomicUsize::new(0));
    let store = Arc::new(RedbConfigurationStore::new(&path, [42; 32])?);
    let a = open(store.clone(), "a", count.clone()).await?;
    let b = open(store.clone(), "b", count.clone()).await?;
    assert!(open(store.clone(), "a", count.clone()).await.is_err());
    lib_integration_tests::apply_desired(
        &a,
        0,
        "request",
        desired(&[("good", 5, false), ("bad", 6, true)]),
    )
    .await?;
    let report = a.reconcile_desired_state().await?;
    assert!(!report.converged());
    let observed = a.graph_control()?.observed();
    assert_eq!(
        observed.components[&component_id(6)].realization,
        RealizationState::CreationFailed
    );
    assert!(observed.components[&component_id(6)].failure.is_some());
    assert_eq!(a.configuration()?.desired.topology.components.len(), 2);
    assert_eq!(a.save_snapshot("before").await?.revision, 1);
    lib_integration_tests::apply_desired(&b, 0, "request", desired(&[("only-b", 7, false)]))
        .await?;
    b.reconcile_desired_state().await?;
    assert_eq!(b.configuration()?.desired.topology.components.len(), 1);
    a.shutdown().await.result?;
    let restored = open(store.clone(), "a", count.clone()).await?;
    assert_eq!(restored.configuration()?.revision, 1);
    assert_eq!(restored.receipt("request").await?.unwrap().revision, 1);
    assert_eq!(
        restored
            .graph_control()?
            .observed()
            .components
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec![component_id(5), component_id(6)]
    );
    lib_integration_tests::apply_desired(
        &restored,
        1,
        "fix",
        desired(&[("good", 5, false), ("bad", 6, false)]),
    )
    .await?;
    assert!(restored.reconcile_desired_state().await?.converged());
    restored
        .apply_snapshot("before")
        .expected_revision(2)
        .request_id("restore")
        .await?;
    assert!(!restored.reconcile_desired_state().await?.converged());
    assert_eq!(restored.configuration()?.revision, 3);
    restored.shutdown().await.result?;
    b.shutdown().await.result?;
    drop((a, b, restored, store));
    let reopened = Arc::new(RedbConfigurationStore::new(&path, [42; 32])?);
    let a = open(reopened, "a", count).await?;
    assert_eq!(a.configuration()?.revision, 3);
    a.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn unavailable_factory_is_visible_and_can_be_registered_after_restart() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [7; 32],
    )?);
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_configuration_store(store.clone())
        .build()
        .await?;
    lib_integration_tests::apply_desired(&core, 0, "add", desired(&[("missing", 8, false)]))
        .await?;
    assert!(!core.reconcile_desired_state().await?.converged());
    assert!(core
        .graph_control()?
        .observed()
        .components
        .contains_key(&component_id(8)));
    let waiting = core.graph_control()?.component_handle_by_name(
        &drasi_core::ComponentName::try_new("missing").expect("fixture component name"),
    )?;
    assert!(waiting
        .observed()?
        .waiting_for
        .iter()
        .any(|dependency| { matches!(dependency, DependencyWait::Factory { .. }) }));
    let count = Arc::new(AtomicUsize::new(0));
    core.register_component_factory(Arc::new(Factory::new(count.clone())))
        .await?;
    tokio::time::timeout(Duration::from_secs(3), waiting.wait_created()).await??;
    assert!(lib_integration_tests::converged(&core).await?);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let accepted = core.configuration()?;
    let error = core
        .add_continuous_model("opaque-query", drasi_lib::Query::cypher("RETURN 1"))
        .await
        .expect_err("query creation must require an explicitly installed query plugin");
    assert!(
        matches!(&error, drasi_lib::DrasiError::Refused(_))
            && error.to_string().contains("is not registered"),
        "{error:#}"
    );
    assert_eq!(core.configuration()?, accepted);
    let opaque = ComponentBatch::builder()
        .service(
            component_name("opaque-service"),
            Box::new(TestService {
                descriptor: ComponentDescriptor::try_new(component_id(9), Vec::new())?,
                config: json!({}),
                start_gate: None,
            }),
        )
        .build()?;
    let error = core
        .apply(Request::merge(drasi_lib::definition::GraphDefinition::new()))
        .provide(opaque)
        .await
        .expect_err("durable admission must reject actual process-local bindings");
    assert!(
        format!("{error:#}")
            .contains("process-local bindings are not persistently reconstructible"),
        "{error:#}"
    );
    assert_eq!(core.configuration()?, accepted);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn restoration_preserves_intent_when_secret_provider_or_factory_versions_are_unavailable(
) -> Result<()> {
    struct Secrets {
        available: bool,
    }
    #[async_trait]
    impl ConfigurationResolver for Secrets {
        fn validate_reference(&self, key: &str) -> Result<()> {
            anyhow::ensure!(key == "token", "unknown secret reference");
            Ok(())
        }
        async fn resolve(&self, _: &str) -> Result<Value> {
            anyhow::ensure!(self.available, "secret is unavailable");
            Ok(json!("test-only-secret"))
        }
    }
    struct Resources {
        provider: bool,
        secret: bool,
    }
    #[async_trait]
    impl ManagementResourceResolver for Resources {
        async fn resolve(
            &self,
            _: &str,
            _: &str,
            spec: &ResourceSpecification,
            _: &ResourceEntry,
        ) -> Result<ResourceHandle> {
            anyhow::ensure!(self.provider, "secret provider is unavailable");
            Ok(ResourceHandle::new(
                spec.purpose,
                Arc::new(ConfigurationResolverResource(Arc::new(Secrets {
                    available: self.secret,
                }))),
            ))
        }
    }
    for unavailable in [
        "provider",
        "secret",
        "implementation-version",
        "configuration-version",
    ] {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(RedbConfigurationStore::new(
            directory.path().join("restore.redb"),
            [45; 32],
        )?);
        let mut target = desired(&[("dependent", 9, false)]);
        let resource = ResourceId::try_new("secrets")?;
        target.topology.resources.push(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::SecretStore,
            ownership: ResourceOwnership::Graph,
            binding: "secrets".into(),
        });
        target.topology.resource_configurations.insert(
            resource.clone(),
            ResourceEntry::custom("test.integration/secrets", json!({}))?,
        );
        let ComponentConstruction::Factory(spec) = &mut target.topology.components[0].construction
        else {
            unreachable!()
        };
        spec.configuration.insert(
            "credential".into(),
            ConfigurationValue::Reference {
                resource,
                key: "token".into(),
                secret: true,
            },
        );
        let target = target.normalized()?;
        let session = store.open("restore").await?;
        session
            .commit(
                0,
                "original",
                &target,
                None,
                first_change("original", &target)?.as_ref(),
            )
            .await?;
        session.snapshot("original").await?;
        session.close().await?;
        let created = Arc::new(AtomicUsize::new(0));
        let mut factory = Factory::new(created.clone());
        if unavailable == "implementation-version" {
            factory.descriptor.implementation =
                ImplementationIdentity::try_new("test.service/managed", "2")?;
        }
        if unavailable == "configuration-version" {
            factory.descriptor.configuration_version = 2;
        }
        let mut factories = FactoryRegistry::standard();
        factories.register(Arc::new(factory))?;
        let core = lib_integration_tests::query_builder()
            .with_id("restore")
            .with_configuration_store(store.clone())
            .with_component_factories(factories)
            .with_management_resources(Arc::new(Resources {
                provider: unavailable != "provider",
                secret: unavailable != "secret",
            }))
            .build()
            .await?;
        assert!(
            !lib_integration_tests::converged(&core).await?,
            "{unavailable}"
        );
        let observed = core.graph_control()?.observed();
        let dependent = &observed.components[&component_id(9)];
        assert!(
            dependent.realization != RealizationState::Created,
            "{unavailable}: {dependent:?}"
        );
        assert_eq!(created.load(Ordering::Acquire), 0, "{unavailable}");
        assert_eq!(core.configuration()?.desired, target);
        assert_eq!(core.receipt("original").await?.unwrap().revision, 1);
        core.shutdown().await.result?;
        let recovered = lib_integration_tests::query_builder()
            .with_id("restore")
            .with_configuration_store(store.clone())
            .with_component_factories(registry(created.clone()))
            .with_management_resources(Arc::new(Resources {
                provider: true,
                secret: true,
            }))
            .build()
            .await?;
        assert!(
            recovered.reconcile_desired_state().await?.converged(),
            "{unavailable}"
        );
        assert_eq!(created.load(Ordering::Acquire), 1);
        assert_eq!(recovered.configuration()?.desired, target);
        recovered.shutdown().await.result?;
        let session = store.open("restore").await?;
        assert_eq!(
            session.load_snapshot("original").await?.unwrap().desired,
            target
        );
        session.close().await?;
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_restore_retains_lease_until_reconciliation_and_cleanup_finish() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("interrupted.redb"),
        [47; 32],
    )?);
    let target = desired(&[("restoring", 10, false)]).normalized()?;
    let seed = store.open("restore").await?;
    seed.commit(
        0,
        "original",
        &target,
        None,
        first_change("original", &target)?.as_ref(),
    )
    .await?;
    seed.close().await?;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let created = Arc::new(AtomicUsize::new(0));
    let mut factory = Factory::new(created.clone());
    factory.create_gate = Some((entered.clone(), release.clone()));
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(factory))?;
    let restoring = tokio::spawn({
        let store = store.clone();
        async move {
            lib_integration_tests::query_builder()
                .with_id("restore")
                .with_configuration_store(store)
                .with_component_factories(factories)
                .build()
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), entered.notified()).await?;
    // Opening publishes declarations; cancel readiness, not the completed builder.
    let restored = restoring.await??;
    let held = restored
        .graph_control()?
        .component_handle_by_name(&component_name("restoring"))?;
    assert_eq!(held.id(), &component_id(10));
    let mut readiness = Box::pin(held.wait_created());
    tokio::select! {
        biased;
        result = &mut readiness => anyhow::bail!(
            "held restoration completed before the constructor was released: {result:?}"
        ),
        _ = std::future::ready(()) => {}
    }
    drop(readiness);
    assert!(matches!(
        store
            .open("restore")
            .await
            .err()
            .expect("cancelled readiness must retain the configuration owner")
            .downcast_ref(),
        Some(ManagementError::AlreadyOwned(_))
    ));
    release.notify_one();
    let released = tokio::time::timeout(Duration::from_secs(5), async {
        held.wait_created().await?;
        assert!(restored.reconcile_desired_state().await?.converged());
        assert_eq!(created.load(Ordering::Acquire), 1);
        assert!(matches!(
            store
                .open("restore")
                .await
                .err()
                .expect("completed restoration must retain the owner until shutdown")
                .downcast_ref(),
            Some(ManagementError::AlreadyOwned(_))
        ));
        restored.shutdown().await.result?;
        loop {
            match store.open("restore").await {
                Ok(session) => return Ok::<_, anyhow::Error>(session),
                Err(error)
                    if matches!(error.downcast_ref(), Some(ManagementError::AlreadyOwned(_))) =>
                {
                    tokio::task::yield_now().await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await??;
    assert_eq!(released.load().await?.desired, target);
    assert_eq!(released.receipt("original").await?.unwrap().revision, 1);
    released.close().await?;
    let reopened = open(store, "restore", created.clone()).await?;
    assert!(reopened.reconcile_desired_state().await?.converged());
    assert_eq!(created.load(Ordering::Acquire), 2);
    reopened.shutdown().await.result?;
    Ok(())
}

async fn instance_stop_retains_pending_managed_construction(
    reconcile_while_stopped: bool,
) -> Result<()> {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let created = Arc::new(AtomicUsize::new(0));
    let mut factory = Factory::new(created.clone());
    factory.create_gate = Some((entered.clone(), release.clone()));
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(factory))?;
    let core = lib_integration_tests::query_builder()
        .with_component_factories(factories)
        .with_construction_timeout_ms(60_000)
        .with_shutdown_timeout_ms(2_000)
        .build()
        .await?;
    core.start().await?;
    lib_integration_tests::apply_desired(
        &core,
        0,
        "held-definition",
        desired(&[("held", 11, false)]),
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(3), entered.notified()).await?;
    assert_eq!(core.configuration()?.revision, 1);
    tokio::time::timeout(Duration::from_secs(3), core.stop()).await??;
    assert!(!core.status().await.is_ok_and(|status| status.running));
    assert_eq!(
        core.receipt("held-definition")
            .await?
            .expect("accepted receipt")
            .revision,
        1
    );
    release.notify_one();
    if reconcile_while_stopped {
        let status =
            tokio::time::timeout(Duration::from_secs(3), core.reconcile_desired_state()).await??;
        assert!(status.applied, "{status:?}");
        assert!(status.error.is_none(), "{status:?}");
    }
    let restart = async {
        core.start().await?;
        let held = core.graph_control()?.component_handle_by_name(
            &drasi_core::ComponentName::try_new("held").expect("fixture component name"),
        )?;
        tokio::time::timeout(Duration::from_secs(3), held.wait_started())
            .await
            .map_err(|error| {
                anyhow::Error::new(error).context(format!(
                    "held did not start after restart (reconcile_while_stopped={}): {:?}",
                    reconcile_while_stopped,
                    held.observed()
                ))
            })??;
        let actual_created = created.load(Ordering::Acquire);
        anyhow::ensure!(
            actual_created == 1,
            "expected one completed construction, got {actual_created}"
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let mut failures = Vec::new();
    if let Err(error) = restart {
        failures.push(error);
    }
    if let Err(error) = core.shutdown().await.result {
        failures.push(error.into());
    }
    if !failures.is_empty() {
        return Err(drasi_lib::error::OperationFailures::new(
            "managed construction restart failed",
            failures,
        )
        .into());
    }
    Ok(())
}

#[tokio::test]
async fn instance_stop_interrupts_managed_construction_current_thread() -> Result<()> {
    for reconcile in [false, true] {
        instance_stop_retains_pending_managed_construction(reconcile).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instance_stop_interrupts_managed_construction_multi_thread() -> Result<()> {
    for reconcile in [false, true] {
        instance_stop_retains_pending_managed_construction(reconcile).await?;
    }
    Ok(())
}

async fn instance_start_joins_managed_activation() -> Result<()> {
    let gate = Arc::new(StartGate::default());
    let created = Arc::new(AtomicUsize::new(0));
    let mut factory = Factory::new(created.clone());
    factory.start_gate = Some(gate.clone());
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(factory))?;
    let core = lib_integration_tests::query_builder()
        .with_component_factories(factories)
        .with_startup_timeout_ms(3_000)
        .build()
        .await?;
    lib_integration_tests::apply_desired(&core, 0, "create", desired(&[("held", 11, false)]))
        .await?;
    assert!(core.reconcile_desired_state().await?.converged());
    let control = core.graph_control()?;
    let revision = control.desired_snapshot().revision;
    let activation = tokio::spawn(async move {
        control
            .start_components(revision, GraphSelection::Exact(vec![component_id(11)]))
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified()).await?;
    let mut startup = Box::pin(core.start());
    let early = tokio::time::timeout(Duration::from_millis(50), &mut startup).await;
    let waited = early.is_err();
    gate.release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), activation)
            .await???
            .summary,
        OperationSummary::Completed
    );
    let result = match early {
        Ok(result) => result,
        Err(_) => tokio::time::timeout(Duration::from_secs(3), startup).await?,
    };
    core.shutdown().await.result?;
    result?;
    assert!(
        waited,
        "instance startup must wait for the existing activation"
    );
    assert_eq!(gate.starts.load(Ordering::SeqCst), 1);
    assert_eq!(created.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn instance_start_joins_managed_activation_current_thread() -> Result<()> {
    instance_start_joins_managed_activation().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instance_start_joins_managed_activation_multi_thread() -> Result<()> {
    instance_start_joins_managed_activation().await
}

#[tokio::test]
async fn stored_definitions_and_snapshots_are_encrypted_and_wrong_keys_fail() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("encrypted.redb");
    let store = RedbConfigurationStore::new(&path, [9; 32])?;
    let session = store.open("instance").await?;
    let mut definition = desired(&[("credential-component", 12, false)]);
    let ComponentConstruction::Factory(spec) = &mut definition.topology.components[0].construction
    else {
        unreachable!()
    };
    let secret = "recognizable-password-that-must-not-occur-on-disk";
    spec.configuration.insert(
        Arc::from("credential"),
        ConfigurationValue::Literal(json!(secret)),
    );
    session
        .commit(
            0,
            "request",
            &definition,
            None,
            first_change("request", &definition)?.as_ref(),
        )
        .await?;
    session.snapshot("saved").await?;
    session.close().await?;
    drop((session, store));
    let bytes = std::fs::read(&path)?;
    assert!(!bytes
        .windows(secret.len())
        .any(|window| window == secret.as_bytes()));
    assert!(RedbConfigurationStore::new(&path, [8; 32]).is_err());
    Ok(())
}

#[tokio::test]
async fn concurrent_revision_writers_cannot_overwrite_each_other() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = RedbConfigurationStore::new(directory.path().join("config.redb"), [5; 32])?;
    let session = store.open("instance").await?;
    let one = desired(&[("one", 13, false)]);
    let two = desired(&[("two", 14, false)]);
    let (first, second) = (first_change("a", &one)?, first_change("b", &two)?);
    let (a, b) = tokio::join!(
        session.commit(0, "a", &one, None, first.as_ref()),
        session.commit(0, "b", &two, None, second.as_ref())
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(session.load().await?.revision, 1);
    session.close().await?;
    let current = CommittedConfiguration {
        revision: 1,
        ..CommittedConfiguration::default()
    };
    let change = configuration_change(&current, &one, "closed", &[], Vec::new())?;
    assert!(session
        .commit(1, "closed", &one, None, change.as_ref())
        .await
        .is_err());
    let again = store.open("instance").await?;
    assert_eq!(again.load().await?.revision, 1);
    again.close().await?;
    Ok(())
}

#[tokio::test]
async fn factory_objects_in_persistent_builder_are_explicitly_rejected() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("config.redb"),
        [1; 32],
    )?);
    let id = drasi_core::ComponentId::generate();
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let (source, _handle) = drasi_lib::application::ApplicationSource::channel(
        "not-a-recipe",
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        std::num::NonZeroUsize::new(1).expect("capacity"),
    )?;
    let output = source.output();
    let batch = ComponentBatch::builder()
        .source(ComponentName::try_new("not-a-recipe")?, Box::new(source))
        .bind_stream(output, stream)
        .build()?;
    let result = lib_integration_tests::query_builder()
        .with_configuration_store(store)
        .with_components(batch)
        .build()
        .await;
    assert!(result.is_err());
    Ok(())
}

mod close_cancellation {
    use super::*;
    use tokio::sync::Notify;

    #[derive(Debug)]
    struct CloseFailure;

    impl std::fmt::Display for CloseFailure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("injected configuration close failure")
        }
    }

    impl std::error::Error for CloseFailure {}

    struct CloseGate {
        entered: Notify,
        release: Notify,
        finished: Notify,
        calls: AtomicUsize,
        fail_first: bool,
    }

    struct Store {
        inner: Arc<RedbConfigurationStore>,
        gate: Arc<CloseGate>,
    }

    struct Session {
        inner: Arc<dyn ConfigurationSession>,
        gate: Arc<CloseGate>,
    }

    #[async_trait]
    impl ConfigurationStore for Store {
        fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
            self.inner.capabilities()
        }

        async fn open(&self, id: &str) -> Result<Arc<dyn ConfigurationSession>> {
            Ok(Arc::new(Session {
                inner: self.inner.open(id).await?,
                gate: self.gate.clone(),
            }))
        }
    }

    #[async_trait]
    impl ConfigurationSession for Session {
        async fn load(&self) -> Result<CommittedConfiguration> {
            self.inner.load().await
        }

        async fn commit(
            &self,
            expected: u64,
            request: &str,
            desired: &DesiredInstance,
            creation: Option<&AcceptedComponentCreation>,
            change: Option<&ConfigurationChange>,
        ) -> Result<AcceptanceReceipt> {
            self.inner
                .commit(expected, request, desired, creation, change)
                .await
        }

        async fn configuration_changes(&self, after: u64) -> Result<Vec<ConfigurationChange>> {
            self.inner.configuration_changes(after).await
        }

        async fn initialize_if_absent(
            &self,
            request_id: &str,
            seed: drasi_lib::management::ConfigurationSeed<'_>,
        ) -> Result<Option<AcceptanceReceipt>> {
            self.inner.initialize_if_absent(request_id, seed).await
        }

        async fn complete_updates(
            &self,
            expected: u64,
            updates: &[ComponentUpdateCompletion],
        ) -> Result<CommittedConfiguration> {
            self.inner.complete_updates(expected, updates).await
        }

        async fn receipt(&self, request: &str) -> Result<Option<AcceptanceReceipt>> {
            self.inner.receipt(request).await
        }

        async fn snapshot(&self, name: &str) -> Result<CommittedConfiguration> {
            self.inner.snapshot(name).await
        }

        async fn load_snapshot(&self, name: &str) -> Result<Option<CommittedConfiguration>> {
            self.inner.load_snapshot(name).await
        }

        async fn close(&self) -> Result<()> {
            let first = self.gate.calls.fetch_add(1, Ordering::SeqCst) == 0;
            if first {
                self.gate.entered.notify_one();
                self.gate.release.notified().await;
                if self.gate.fail_first {
                    self.gate.finished.notify_one();
                    return Err(CloseFailure.into());
                }
            }
            let result = self.inner.close().await;
            self.gate.finished.notify_one();
            result
        }
    }

    async fn verify_cancelled_close() -> Result<()> {
        for fail_first in [false, true] {
            let directory = tempfile::tempdir()?;
            let inner = Arc::new(RedbConfigurationStore::new(
                directory.path().join("close.redb"),
                [43; 32],
            )?);
            let gate = Arc::new(CloseGate {
                entered: Notify::new(),
                release: Notify::new(),
                finished: Notify::new(),
                calls: AtomicUsize::new(0),
                fail_first,
            });
            let core = Arc::new(
                lib_integration_tests::query_builder()
                    .with_id("closing")
                    .with_configuration_store(Arc::new(Store {
                        inner: inner.clone(),
                        gate: gate.clone(),
                    }))
                    .build()
                    .await?,
            );
            let expected = core.configuration()?;
            let shutdown = tokio::spawn({
                let core = core.clone();
                async move { core.shutdown().await }
            });
            tokio::time::timeout(Duration::from_secs(5), gate.entered.notified()).await?;
            assert!(matches!(
                inner
                    .open("closing")
                    .await
                    .err()
                    .expect("held close must retain the lease")
                    .downcast_ref(),
                Some(ManagementError::AlreadyOwned(_))
            ));

            let created = Arc::new(AtomicUsize::new(0));
            let sibling = open(inner.clone(), "sibling", created.clone()).await?;
            lib_integration_tests::apply_desired(
                &sibling,
                0,
                "add",
                desired(&[("unrelated", 15, false)]),
            )
            .await?;
            assert!(sibling.reconcile_desired_state().await?.converged());
            assert_eq!(created.load(Ordering::SeqCst), 1);
            sibling.shutdown().await.result?;

            shutdown.abort();
            assert!(shutdown
                .await
                .expect_err("the shutdown caller was cancelled")
                .is_cancelled());
            gate.release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), gate.finished.notified()).await?;

            let retry = core.shutdown().await.result;
            assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
            if fail_first {
                assert!(
                    retry
                        .expect_err("the first close failed")
                        .downcast_ref::<CloseFailure>()
                        .is_some(),
                    "retry must report the original failed close"
                );
                assert!(matches!(
                    inner
                        .open("closing")
                        .await
                        .err()
                        .expect("failed close must retain the lease")
                        .downcast_ref(),
                    Some(ManagementError::AlreadyOwned(_))
                ));
                core.shutdown().await.result?;
                assert_eq!(gate.calls.load(Ordering::SeqCst), 2);
            } else {
                retry?;
            }
            core.shutdown().await.result?;
            let reopened = inner.open("closing").await?;
            assert_eq!(reopened.load().await?, expected);
            reopened.close().await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cancelled_management_close_retains_result_and_owner_current_thread() -> Result<()> {
        verify_cancelled_close().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_management_close_retains_result_and_owner_multi_thread() -> Result<()> {
        verify_cancelled_close().await
    }
}

mod restore_errors {
    use super::*;
    use drasi_lib::error::OperationFailures;

    #[derive(Debug, PartialEq, Eq)]
    enum StoreFailure {
        Load,
        Close,
    }

    impl std::fmt::Display for StoreFailure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(match self {
                Self::Load => "injected configuration load failure",
                Self::Close => "injected configuration close failure",
            })
        }
    }

    impl std::error::Error for StoreFailure {}

    struct RestoreStore(Arc<RestoreSession>);

    struct RestoreSession {
        invalid_topology: bool,
        close_fails: bool,
        loads: AtomicUsize,
        closes: AtomicUsize,
    }

    #[async_trait]
    impl ConfigurationStore for RestoreStore {
        fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
            drasi_lib::management::persistent_configuration_claims()
        }

        async fn open(&self, _: &str) -> Result<Arc<dyn ConfigurationSession>> {
            Ok(self.0.clone())
        }
    }

    #[async_trait]
    impl ConfigurationSession for RestoreSession {
        async fn load(&self) -> Result<CommittedConfiguration> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            if !self.invalid_topology {
                return Err(
                    anyhow::Error::new(StoreFailure::Load).context("reading stored definition")
                );
            }
            let mut configuration = CommittedConfiguration {
                desired: desired(&[("invalid", 1, false)]),
                ..CommittedConfiguration::default()
            };
            configuration
                .desired
                .topology
                .readiness_required
                .insert(component_id(2));
            Ok(configuration)
        }

        async fn commit(
            &self,
            _: u64,
            _: &str,
            _: &DesiredInstance,
            _: Option<&AcceptedComponentCreation>,
            _: Option<&ConfigurationChange>,
        ) -> Result<AcceptanceReceipt> {
            panic!("failed restore must not commit configuration");
        }

        async fn configuration_changes(&self, _: u64) -> Result<Vec<ConfigurationChange>> {
            panic!("failed restore must not read configuration changes");
        }

        async fn initialize_if_absent(
            &self,
            _request_id: &str,
            _seed: drasi_lib::management::ConfigurationSeed<'_>,
        ) -> Result<Option<AcceptanceReceipt>> {
            Err(
                drasi_lib::management::ManagementError::UnsupportedOperation("initialization")
                    .into(),
            )
        }

        async fn complete_updates(
            &self,
            _: u64,
            _: &[ComponentUpdateCompletion],
        ) -> Result<CommittedConfiguration> {
            panic!("failed restore must not complete updates");
        }

        async fn receipt(&self, _: &str) -> Result<Option<AcceptanceReceipt>> {
            panic!("failed restore must not read receipts");
        }

        async fn snapshot(&self, _: &str) -> Result<CommittedConfiguration> {
            panic!("failed restore must not save snapshots");
        }

        async fn load_snapshot(&self, _: &str) -> Result<Option<CommittedConfiguration>> {
            panic!("failed restore must not load named snapshots");
        }

        async fn close(&self) -> Result<()> {
            self.closes.fetch_add(1, Ordering::SeqCst);
            if self.close_fails {
                Err(anyhow::Error::new(StoreFailure::Close).context("closing failed restore"))
            } else {
                Ok(())
            }
        }
    }

    async fn verify_restore_errors() {
        for invalid_topology in [false, true] {
            for close_fails in [false, true] {
                let session = Arc::new(RestoreSession {
                    invalid_topology,
                    close_fails,
                    loads: AtomicUsize::new(0),
                    closes: AtomicUsize::new(0),
                });
                let error = lib_integration_tests::query_builder()
                    .with_id("restore-failure")
                    .with_configuration_store(Arc::new(RestoreStore(session.clone())))
                    .build()
                    .await
                    .err()
                    .expect("invalid stored configuration must fail construction");

                assert_eq!(session.loads.load(Ordering::SeqCst), 1);
                assert_eq!(session.closes.load(Ordering::SeqCst), 1);
                if invalid_topology {
                    assert!(
                        matches!(error.downcast_ref::<GraphError>(),
                            Some(GraphError::Topology { reason, .. })
                                if reason == "desired topology references undeclared nodes or resources"),
                        "original validation cause was lost: {error:#}"
                    );
                    assert!(
                        format!("{error:#}").contains("invalid persisted desired configuration")
                    );
                } else {
                    assert_eq!(
                        error.downcast_ref::<StoreFailure>(),
                        Some(&StoreFailure::Load),
                        "original load cause was lost: {error:#}"
                    );
                    assert!(format!("{error:#}").contains("reading stored definition"));
                }
                let cleanup = error.downcast_ref::<OperationFailures>();
                if close_fails {
                    let failures = cleanup
                        .expect("cleanup failure must remain inspectable")
                        .failures();
                    assert_eq!(failures.len(), 1);
                    assert_eq!(
                        failures[0].downcast_ref::<StoreFailure>(),
                        Some(&StoreFailure::Close)
                    );
                    assert!(format!("{error:#}").contains("injected configuration close failure"));
                } else {
                    assert!(
                        cleanup.is_none(),
                        "successful cleanup must not add a failure"
                    );
                }
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn configuration_restore_retains_primary_and_cleanup_failures_current_thread() {
        verify_restore_errors().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configuration_restore_retains_primary_and_cleanup_failures_multi_thread() {
        verify_restore_errors().await;
    }
}

struct FaultStore {
    inner: Arc<RedbConfigurationStore>,
    fault: Arc<AtomicUsize>,
}
struct FaultSession {
    inner: Arc<dyn ConfigurationSession>,
    fault: Arc<AtomicUsize>,
}
#[async_trait]
impl ConfigurationStore for FaultStore {
    fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
        self.inner.capabilities()
    }

    async fn open(&self, id: &str) -> Result<Arc<dyn ConfigurationSession>> {
        Ok(Arc::new(FaultSession {
            inner: self.inner.open(id).await?,
            fault: self.fault.clone(),
        }))
    }
}
#[async_trait]
impl ConfigurationSession for FaultSession {
    async fn new_request_id(&self) -> Result<String> {
        self.inner.new_request_id().await
    }
    async fn load(&self) -> Result<CommittedConfiguration> {
        if self
            .fault
            .compare_exchange(6, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            anyhow::bail!("injected failure confirming committed configuration");
        }
        let mut committed = self.inner.load().await?;
        for fault in 7..=9 {
            if self
                .fault
                .compare_exchange(fault, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                match fault {
                    7 => committed.revision = committed.revision.saturating_sub(1),
                    8 => committed.desired = DesiredInstance::default(),
                    9 => {
                        committed.revision += 1;
                        committed.desired.version = 0;
                    }
                    _ => unreachable!(),
                }
            }
        }
        Ok(committed)
    }
    async fn commit(
        &self,
        expected: u64,
        id: &str,
        definition: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> Result<AcceptanceReceipt> {
        // Fault 13 is for the completion that follows the commit.
        let fault = match self.fault.load(Ordering::SeqCst) {
            13 => 0,
            _ => self.fault.swap(0, Ordering::SeqCst),
        };
        if fault == 1 {
            anyhow::bail!("injected failure before commit");
        }
        if fault == 4 {
            std::process::exit(70);
        }
        let mut receipt = self
            .inner
            .commit(expected, id, definition, creation, change)
            .await?;
        if fault == 2 {
            anyhow::bail!("injected lost response after commit");
        }
        if fault == 3 {
            std::process::exit(71);
        }
        if fault == 5 {
            self.fault.store(6, Ordering::SeqCst);
            anyhow::bail!("injected response loss with unavailable confirmation");
        }
        match fault {
            10 => receipt.request_id = "different-request".into(),
            11 => receipt.revision += 1,
            12 => receipt.durable = false,
            _ => {}
        }
        Ok(receipt)
    }
    async fn configuration_changes(&self, after: u64) -> Result<Vec<ConfigurationChange>> {
        self.inner.configuration_changes(after).await
    }
    async fn initialize_if_absent(
        &self,
        request_id: &str,
        seed: drasi_lib::management::ConfigurationSeed<'_>,
    ) -> Result<Option<AcceptanceReceipt>> {
        self.inner.initialize_if_absent(request_id, seed).await
    }

    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> Result<CommittedConfiguration> {
        if self
            .fault
            .compare_exchange(13, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            std::process::exit(73);
        }
        self.inner.complete_updates(expected, updates).await
    }
    async fn receipt(&self, id: &str) -> Result<Option<AcceptanceReceipt>> {
        self.inner.receipt(id).await
    }
    async fn snapshot(&self, id: &str) -> Result<CommittedConfiguration> {
        self.inner.snapshot(id).await
    }
    async fn load_snapshot(&self, id: &str) -> Result<Option<CommittedConfiguration>> {
        self.inner.load_snapshot(id).await
    }
    async fn list_snapshots(
        &self,
        after: Option<&str>,
        limit: std::num::NonZeroUsize,
    ) -> Result<Vec<ConfigurationSnapshotSummary>> {
        self.inner.list_snapshots(after, limit).await
    }
    async fn delete_snapshot(&self, name: &str, expected: u64) -> Result<bool> {
        self.inner.delete_snapshot(name, expected).await
    }
    async fn journal_incarnation(&self) -> Result<Option<u64>> {
        self.inner.journal_incarnation().await
    }
    async fn keep_journal_incarnation(&self, incarnation: u64) -> Result<u64> {
        self.inner.keep_journal_incarnation(incarnation).await
    }
    async fn close(&self) -> Result<()> {
        self.inner.close().await
    }
}

#[tokio::test]
async fn inconsistent_store_receipts_do_not_report_acceptance_or_start_construction() -> Result<()>
{
    for fault_value in [10, 11, 12] {
        let directory = tempfile::tempdir()?;
        let count = Arc::new(AtomicUsize::new(0));
        let fault = Arc::new(AtomicUsize::new(0));
        let core = lib_integration_tests::query_builder()
            .with_component_factories(registry(count.clone()))
            .with_configuration_store(Arc::new(FaultStore {
                inner: Arc::new(RedbConfigurationStore::new(
                    directory.path().join("receipts.redb"),
                    [27; 32],
                )?),
                fault: fault.clone(),
            }))
            .build()
            .await?;
        fault.store(fault_value, Ordering::SeqCst);
        let outcome = lib_integration_tests::apply_desired(
            &core,
            0,
            "requested",
            desired(&[("saved", 16, false)]),
        )
        .await;
        assert!(
            outcome.is_err(),
            "invalid receipt {fault_value} was accepted: {outcome:?}"
        );
        assert!(core.configuration().is_err());
        assert!(!lib_integration_tests::converged(&core).await?);
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let receipt = core.receipt("requested").await?.unwrap();
        assert_eq!(receipt.request_id, "requested");
        assert_eq!(receipt.revision, 1);
        assert!(receipt.durable);
        assert!(core.reconcile_desired_state().await?.converged());
        assert_eq!(core.configuration()?.revision, 1);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        core.shutdown().await.result?;
    }
    Ok(())
}

#[tokio::test]
async fn regressed_changed_and_invalid_store_reads_cannot_replace_confirmed_state() -> Result<()> {
    for (fault_value, reason) in [
        (7, "regressed"),
        (8, "without advancing"),
        (9, "invalid persisted desired configuration"),
    ] {
        let directory = tempfile::tempdir()?;
        let count = Arc::new(AtomicUsize::new(0));
        let fault = Arc::new(AtomicUsize::new(0));
        let core = lib_integration_tests::query_builder()
            .with_component_factories(registry(count.clone()))
            .with_configuration_store(Arc::new(FaultStore {
                inner: Arc::new(RedbConfigurationStore::new(
                    directory.path().join("reads.redb"),
                    [29; 32],
                )?),
                fault: fault.clone(),
            }))
            .build()
            .await?;
        lib_integration_tests::apply_desired(&core, 0, "initial", desired(&[("saved", 16, false)]))
            .await?;
        assert!(core.reconcile_desired_state().await?.converged());
        let confirmed = core.configuration()?;
        fault.store(fault_value, Ordering::SeqCst);
        let error = core.reconcile_desired_state().await.unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert!(core.configuration().is_err());
        assert!(!lib_integration_tests::converged(&core).await?);
        core.save_snapshot("authoritative").await?;
        assert_eq!(core.snapshot("authoritative").await?, confirmed);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(core.reconcile_desired_state().await?.converged());
        assert_eq!(core.configuration()?, confirmed);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        core.shutdown().await.result?;
    }
    Ok(())
}

#[tokio::test]
async fn commit_failure_prevents_construction_and_lost_response_is_resolved_by_request_id(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("fault.redb"),
        [4; 32],
    )?);
    let count = Arc::new(AtomicUsize::new(0));
    let fault = Arc::new(AtomicUsize::new(1));
    let core = lib_integration_tests::query_builder()
        .with_id("fault")
        .with_component_factories(registry(count.clone()))
        .with_configuration_store(Arc::new(FaultStore {
            inner: store.clone(),
            fault: fault.clone(),
        }))
        .build()
        .await?;
    assert!(lib_integration_tests::apply_desired(
        &core,
        0,
        "before",
        desired(&[("saved", 16, false)])
    )
    .await
    .is_err());
    assert_eq!(core.configuration()?.revision, 0);
    assert!(core.receipt("before").await?.is_none());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    fault.store(2, Ordering::SeqCst);
    assert!(lib_integration_tests::apply_desired(
        &core,
        0,
        "after",
        desired(&[("saved", 16, false)])
    )
    .await
    .is_err());
    assert_eq!(core.receipt("after").await?.unwrap().revision, 1);
    assert_eq!(core.configuration()?.revision, 1);
    let live = core.status().await?;
    assert_eq!(live.accepted_revision, 1);
    assert!(lib_integration_tests::converged(&core).await?, "{live:?}");
    assert_eq!(count.load(Ordering::SeqCst), 1);
    core.shutdown().await.result?;
    let restored = open(store, "fault", count.clone()).await?;
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let receipt = lib_integration_tests::apply_desired(
        &restored,
        0,
        "after",
        desired(&[("saved", 16, false)]),
    )
    .await?;
    assert_eq!(receipt.revision, 1);
    assert!(receipt.durable);
    assert!(restored.reconcile_desired_state().await?.converged());
    assert_eq!(count.load(Ordering::SeqCst), 2);
    restored.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn unavailable_commit_confirmation_is_explicit_and_reconcile_reloads_authoritative_state(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("uncertain.redb"),
        [12; 32],
    )?);
    let count = Arc::new(AtomicUsize::new(0));
    let fault = Arc::new(AtomicUsize::new(0));
    let core = lib_integration_tests::query_builder()
        .with_id("uncertain")
        .with_component_factories(registry(count.clone()))
        .with_configuration_store(Arc::new(FaultStore {
            inner: store,
            fault: fault.clone(),
        }))
        .build()
        .await?;
    fault.store(5, Ordering::SeqCst);
    let error = lib_integration_tests::apply_desired(
        &core,
        0,
        "uncertain",
        desired(&[("saved", 16, false)]),
    )
    .await
    .expect_err("the response and its confirmation are unavailable");
    assert!(
        error.to_string().contains("could not be confirmed"),
        "{error}"
    );
    assert!(
        core.configuration().is_err(),
        "unconfirmed cached state must not appear authoritative"
    );
    // A request without an ID would take one from the store, which may
    // expire receipts: it is refused while acceptance is unconfirmed.
    assert!(
        matches!(
            core.apply(Request::replace(services(&["unconfirmed"])?)).await,
            Err(error) if error.to_string().contains("could not be confirmed")
        ),
        "do not expire receipts while configuration acceptance is unconfirmed"
    );
    assert!(!lib_integration_tests::converged(&core).await?);
    assert!(core.status().await?.error.is_some());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(core.receipt("uncertain").await?.unwrap().revision, 1);
    let recovered = core.reconcile_desired_state().await?;
    assert_eq!(recovered.revision, 1);
    assert!(recovered.converged(), "{recovered:?}");
    assert_eq!(core.configuration()?.revision, 1);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
#[ignore = "subprocess crash worker invoked by the crash recovery test"]
async fn management_crash_worker() -> Result<()> {
    let path = std::env::var_os("DRASI_MANAGEMENT_CRASH_PATH").expect("worker path");
    let phase: usize = std::env::var("DRASI_MANAGEMENT_CRASH_PHASE")?.parse()?;
    let store = Arc::new(RedbConfigurationStore::new(path, [31; 32])?);
    let core = lib_integration_tests::query_builder()
        .with_id("crash")
        .with_component_factories(registry(Arc::new(AtomicUsize::new(0))))
        .with_configuration_store(Arc::new(FaultStore {
            inner: store,
            fault: Arc::new(AtomicUsize::new(phase)),
        }))
        .build()
        .await?;
    lib_integration_tests::apply_desired(
        &core,
        0,
        "crash-request",
        desired(&[("retained", 17, false), ("failed", 18, true)]),
    )
    .await?;
    core.reconcile_desired_state().await?;
    anyhow::bail!("crash worker unexpectedly completed")
}

#[test]
fn process_crashes_before_commit_after_commit_and_during_creation_recover_exact_intent(
) -> Result<()> {
    for (phase, code) in [(4, 70), (3, 71), (0, 72)] {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("crash.redb");
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .args([
                "--exact",
                "management_crash_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("DRASI_MANAGEMENT_CRASH_PATH", &path)
            .env("DRASI_MANAGEMENT_CRASH_PHASE", phase.to_string());
        if phase == 0 {
            command.env("DRASI_TEST_CRASH_DURING_CREATE", "1");
        }
        let result = command.output()?;
        assert_eq!(
            result.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let store = Arc::new(RedbConfigurationStore::new(&path, [31; 32])?);
                let count = Arc::new(AtomicUsize::new(0));
                let core = open(store, "crash", count.clone()).await?;
                assert_eq!(
                    core.configuration()?.revision,
                    if phase == 4 { 0 } else { 1 }
                );
                if phase != 4 {
                    assert_eq!(core.receipt("crash-request").await?.unwrap().revision, 1);
                    let graph = core.graph_control()?;
                    let retained = graph.component_handle_by_id(&component_id(17))?;
                    tokio::time::timeout(Duration::from_secs(3), retained.wait_created()).await??;
                    let failed = graph.component_handle_by_id(&component_id(18))?;
                    let error = tokio::time::timeout(Duration::from_secs(3), failed.wait_created())
                        .await?
                        .expect_err("the retained bad definition must fail construction");
                    assert!(
                        matches!(&error, GraphError::Reported { .. })
                            && format!("{error:#}").contains("deliberate constructor failure"),
                        "{error:#}"
                    );
                    let observed = graph.observed();
                    assert_eq!(
                        observed.components.keys().cloned().collect::<Vec<_>>(),
                        vec![component_id(17), component_id(18)]
                    );
                    assert_eq!(
                        observed.components[&component_id(18)].realization,
                        RealizationState::CreationFailed
                    );
                    assert_eq!(
                        observed.components[&component_id(18)]
                            .failure
                            .as_ref()
                            .expect("the deliberate constructor failure must remain visible")
                            .disposition,
                        FailureDisposition::Terminal
                    );
                    assert_eq!(count.load(Ordering::Acquire), 2);
                } else {
                    assert!(core.graph_control()?.observed().components.is_empty());
                    assert!(core.receipt("crash-request").await?.is_none());
                    assert_eq!(count.load(Ordering::Acquire), 0);
                }
                core.shutdown().await.result?;
                anyhow::Ok(())
            })?;
    }
    Ok(())
}

#[tokio::test]
async fn blocked_creation_does_not_delay_durable_acceptance_and_cancelled_waits_do_not_lose_work(
) -> Result<()> {
    struct BlockingFactory {
        inner: Factory,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl ComponentFactory for BlockingFactory {
        fn declare(
            &self,
            context: &drasi_lib::graph::DeclareContext<'_>,
        ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
            self.inner.declare(context)
        }
        fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
            self.inner.kind_capabilities()
        }
        fn descriptor(&self) -> &FactoryDescriptor {
            self.inner.descriptor()
        }
        fn validate(&self, spec: &ComponentSpecification) -> Result<()> {
            self.inner.validate(spec)
        }
        async fn create(
            &self,
            context: ConstructionContext,
        ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
            self.entered.notify_one();
            self.release.notified().await;
            self.inner.create(context).await
        }
    }
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("pending.redb"),
        [12; 32],
    )?);
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let created = Arc::new(AtomicUsize::new(0));
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(BlockingFactory {
        inner: Factory::new(created.clone()),
        entered: entered.clone(),
        release: release.clone(),
    }))?;
    let core = lib_integration_tests::query_builder()
        .with_id("pending")
        .with_component_factories(factories)
        .with_configuration_store(store.clone())
        .build()
        .await?;
    let receipt = tokio::time::timeout(
        Duration::from_secs(2),
        lib_integration_tests::apply_desired(
            &core,
            0,
            "pending",
            desired(&[("pending", 19, false)]),
        ),
    )
    .await??;
    assert!(receipt.durable);
    tokio::time::timeout(Duration::from_secs(2), entered.notified()).await?;
    assert!(!lib_integration_tests::converged(&core).await?);
    assert_eq!(
        core.graph_control()?.observed().components[&component_id(19)].realization,
        RealizationState::Creating
    );
    let requested =
        tokio::time::timeout(Duration::from_secs(2), core.reconcile_desired_state()).await??;
    assert!(requested.applied, "{requested:?}");
    assert!(!requested.converged(), "{requested:?}");
    assert!(requested.error.is_none(), "{requested:?}");
    let pending = core
        .graph_control()?
        .component_handle_by_name(&component_name("pending"))?;
    assert_eq!(pending.id(), &component_id(19));
    let generation = pending.generation();
    assert!(
        tokio::time::timeout(Duration::from_millis(20), pending.wait_created())
            .await
            .is_err()
    );
    assert_eq!(created.load(Ordering::Acquire), 0);
    assert_eq!(pending.observed()?.realization, RealizationState::Creating);
    assert_eq!(core.receipt("pending").await?, Some(receipt.clone()));
    assert!(matches!(
        store
            .open("pending")
            .await
            .err()
            .expect("cancelled readiness must not release the active configuration owner")
            .downcast_ref(),
        Some(ManagementError::AlreadyOwned(_))
    ));
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), pending.wait_created()).await??;
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(
        core.graph_control()?
            .component_handle_by_name(&component_name("pending"))?
            .generation(),
        generation
    );
    assert_eq!(created.load(Ordering::Acquire), 1);
    assert_eq!(core.configuration()?.revision, receipt.revision);
    assert_eq!(core.receipt("pending").await?, Some(receipt.clone()));
    core.shutdown().await.result?;
    let released = store.open("pending").await?;
    assert_eq!(released.load().await?.revision, receipt.revision);
    assert_eq!(released.receipt("pending").await?, Some(receipt));
    released.close().await?;
    Ok(())
}

#[tokio::test]
async fn resource_recipe_changes_preserve_cleanup_ownership_and_retry_the_committed_target(
) -> Result<()> {
    use std::sync::atomic::AtomicBool;
    struct Cleanup {
        fail: Arc<AtomicBool>,
        cleaned: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ResourceCleanup for Cleanup {
        async fn shutdown(&self) -> Result<()> {
            if self.fail.swap(false, Ordering::SeqCst) {
                anyhow::bail!("injected provider cleanup failure");
            }
            self.cleaned.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    struct Resources {
        fail: Arc<AtomicBool>,
        created: Arc<AtomicUsize>,
        cleaned: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl ManagementResourceResolver for Resources {
        fn plan_update(
            &self,
            resource: &ResourceId,
            previous: &DesiredTopology,
            desired: &DesiredTopology,
        ) -> Result<ComponentUpdatePlan> {
            for topology in [previous, desired] {
                let ResourceEntry::Custom { config, .. } =
                    &topology.resource_configurations[resource]
                else {
                    anyhow::bail!("provider owner entries are custom");
                };
                anyhow::ensure!(
                    config["value"].as_u64().is_some(),
                    "provider owner updates require an unsigned value"
                );
            }
            Ok(ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Preserve,
            })
        }

        async fn resolve(
            &self,
            _: &str,
            _: &str,
            spec: &ResourceSpecification,
            entry: &ResourceEntry,
        ) -> Result<ResourceHandle> {
            let ResourceEntry::Custom { config: value, .. } = entry else {
                anyhow::bail!("provider owner entries are custom");
            };
            self.created.fetch_add(1, Ordering::SeqCst);
            Ok(ResourceHandle::new(
                spec.purpose,
                Arc::new(value["value"].as_u64().unwrap() as usize),
            )
            .with_cleanup(Arc::new(Cleanup {
                fail: self.fail.clone(),
                cleaned: self.cleaned.clone(),
            })))
        }
    }
    let fail = Arc::new(AtomicBool::new(false));
    let created = Arc::new(AtomicUsize::new(0));
    let cleaned = Arc::new(AtomicUsize::new(0));
    let count = Arc::new(AtomicUsize::new(0));
    let mut factory = Factory::new(count.clone());
    factory.descriptor.dependencies.insert(
        Arc::from("provider"),
        ResourceRequirement::exactly_one::<usize>(ResourcePurpose::State),
    );
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(factory))?;
    let directory = tempfile::tempdir()?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.path().join("resources.redb"),
        [11; 32],
    )?);
    let core = lib_integration_tests::query_builder()
        .with_component_factories(factories)
        .with_configuration_store(store)
        .with_management_resources(Arc::new(Resources {
            fail: fail.clone(),
            created: created.clone(),
            cleaned: cleaned.clone(),
        }))
        .build()
        .await?;
    let mut first = desired(&[("component", 20, false)]);
    let resource = ResourceId::try_new("state")?;
    first.topology.resources.push(ResourceSpecification {
        id: resource.clone(),
        purpose: ResourcePurpose::State,
        ownership: ResourceOwnership::Graph,
        binding: Arc::from("provider"),
    });
    first.topology.resource_configurations.insert(
        resource.clone(),
        ResourceEntry::custom("test.integration/provider", json!({"value":1}))?,
    );
    let ComponentConstruction::Factory(spec) = &mut first.topology.components[0].construction
    else {
        unreachable!()
    };
    spec.dependencies
        .insert(Arc::from("provider"), vec![resource.clone()]);
    lib_integration_tests::apply_desired(&core, 0, "one", first.clone()).await?;
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(created.load(Ordering::SeqCst), 1);
    lib_integration_tests::apply_desired(&core, 1, "same", first.clone()).await?;
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(created.load(Ordering::SeqCst), 1);
    fail.store(true, Ordering::SeqCst);
    first.topology.resource_configurations.insert(
        resource,
        ResourceEntry::custom("test.integration/provider", json!({"value":2}))?,
    );
    lib_integration_tests::apply_desired(&core, 1, "two", first).await?;
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(core.configuration()?.revision, 2);
    assert_eq!(created.load(Ordering::SeqCst), 2);
    assert_eq!(cleaned.load(Ordering::SeqCst), 1);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    core.shutdown().await.result?;
    assert_eq!(cleaned.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn desired_changes_preserve_direct_components_and_reject_implicit_adoption() -> Result<()> {
    let descriptor = ComponentDescriptor::try_new(
        ComponentId::try_new("da14c9e0-dc5a-536d-a9a8-bb4a191950c2")?,
        Vec::new(),
    )?;
    let batch = ComponentBatch::builder()
        .service(
            drasi_lib::graph::ComponentName::try_new("fixture-service-1")
                .expect("fixture component name"),
            Box::new(TestService {
                descriptor: descriptor.clone(),
                config: json!({"direct":true}),
                start_gate: None,
            }),
        )
        .build()?;
    let count = Arc::new(AtomicUsize::new(0));
    let core = lib_integration_tests::query_builder()
        .with_component_factories(registry(count.clone()))
        .with_components(batch)
        .build()
        .await?;
    let before = core.configuration()?;
    assert_eq!(before.desired.topology.components.len(), 1);
    assert_eq!(before.desired.topology.components[0].descriptor, descriptor);
    let mut adoption = desired(&[("fixture-service-1", 21, false)]);
    adoption.topology.components[0].descriptor = descriptor.clone();
    let ComponentConstruction::Factory(specification) =
        &mut adoption.topology.components[0].construction
    else {
        unreachable!()
    };
    specification.descriptor = descriptor;
    let error = lib_integration_tests::apply_desired(&core, before.revision, "adopt", adoption)
        .await
        .expect_err("a factory recipe must not adopt a preconstructed object");
    assert!(
        error
            .to_string()
            .contains("external objects require explicit removal and addition"),
        "{error:#}"
    );
    assert_eq!(core.configuration()?, before);
    assert!(core.receipt("adopt").await?.is_none());
    assert_eq!(count.load(Ordering::Acquire), 0);
    let direct = core
        .graph_control()?
        .component_handle_by_name(&component_name("fixture-service-1"))?;
    direct.start().await?;
    let generation = direct.generation();
    let mut managed = before.desired.clone();
    managed
        .topology
        .components
        .extend(desired(&[("managed", 22, false)]).topology.components);
    let accepted =
        lib_integration_tests::apply_desired(&core, before.revision, "managed", managed).await?;
    assert_eq!(accepted.revision, before.revision + 1);
    assert!(core.reconcile_desired_state().await?.converged());
    let removed = lib_integration_tests::apply_desired(
        &core,
        accepted.revision,
        "remove-managed",
        before.desired,
    )
    .await?;
    assert_eq!(removed.revision, accepted.revision + 1);
    assert!(core.reconcile_desired_state().await?.converged());
    assert_eq!(
        core.graph_control()?
            .component_handle_by_name(&component_name("fixture-service-1"))?
            .generation(),
        generation
    );
    assert_eq!(direct.observed()?.lifecycle, ComponentLifecycle::Running);
    assert_eq!(count.load(Ordering::Acquire), 1);
    assert!(core
        .graph_control()?
        .component_handle_by_name(
            &drasi_core::ComponentName::try_new("managed").expect("fixture component name")
        )
        .is_err());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn pending_managed_construction_allows_unrelated_admission_and_component_stop() -> Result<()>
{
    struct GatedFactory {
        inner: Factory,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl ComponentFactory for GatedFactory {
        fn declare(
            &self,
            context: &drasi_lib::graph::DeclareContext<'_>,
        ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
            self.inner.declare(context)
        }
        fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
            self.inner.kind_capabilities()
        }
        fn descriptor(&self) -> &FactoryDescriptor {
            self.inner.descriptor()
        }
        fn validate(&self, specification: &ComponentSpecification) -> Result<()> {
            self.inner.validate(specification)
        }
        async fn create(
            &self,
            context: ConstructionContext,
        ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
            self.entered.notify_one();
            self.release.notified().await;
            self.inner.create(context).await
        }
    }
    let entered = Arc::new(tokio::sync::Notify::new());
    let created = Arc::new(AtomicUsize::new(0));
    let mut factories = FactoryRegistry::standard();
    factories.register(Arc::new(GatedFactory {
        inner: Factory::new(created.clone()),
        entered: entered.clone(),
        release: Arc::new(tokio::sync::Notify::new()),
    }))?;
    let core = lib_integration_tests::query_builder()
        .with_component_factories(factories)
        .build()
        .await?;
    core.start().await?;
    let accepted = lib_integration_tests::apply_desired(
        &core,
        0,
        "pending",
        desired(&[("pending", 19, false)]),
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(2), entered.notified()).await?;
    let unrelated = tokio::time::timeout(
        Duration::from_secs(2),
        lib_integration_tests::add_component(
            &core,
            ComponentAddition::new(
                drasi_lib::graph::ComponentName::try_new("fixture-addition-2")
                    .expect("fixture component name"),
                ConstructedComponent::service(Box::new(TestService {
                    descriptor: ComponentDescriptor::try_new(
                        ComponentId::try_new("34477fb3-de45-50e4-adb1-60b10b895741")?,
                        Vec::new(),
                    )?,
                    config: json!({"unrelated":true}),
                    start_gate: None,
                })),
            ),
        ),
    )
    .await??;
    let after_addition = core.configuration()?;
    assert_eq!(after_addition.revision, accepted.revision + 1);
    assert!(after_addition
        .desired
        .topology
        .components
        .iter()
        .any(|node| node.descriptor.id() == unrelated.id()));
    assert_eq!(core.receipt("pending").await?, Some(accepted));
    tokio::time::timeout(Duration::from_secs(2), unrelated.wait_started()).await??;
    let pending = core.graph_control()?.component_handle_by_name(
        &drasi_core::ComponentName::try_new("pending").expect("fixture component name"),
    )?;
    tokio::time::timeout(Duration::from_secs(2), pending.stop()).await??;
    assert_eq!(
        created.load(Ordering::Acquire),
        0,
        "cancelled construction must not complete"
    );
    assert_eq!(unrelated.observed()?.lifecycle, ComponentLifecycle::Running);
    assert_eq!(core.configuration()?.revision, after_addition.revision);
    assert!(core
        .graph_control()?
        .component_handle_by_name(
            &drasi_core::ComponentName::try_new("pending").expect("fixture component name")
        )
        .is_ok());
    tokio::time::timeout(Duration::from_secs(2), core.shutdown())
        .await?
        .result?;
    Ok(())
}

/// An application channel reaction whose application stops reading holds no
/// stop back, and loses and repeats nothing because of it: a stop of the
/// reaction, of the instance or of its query interrupts the delivery the
/// full channel cannot take and keeps it unconfirmed.
mod unread_channel_reaction {
    use super::*;

    const CHANGES: i64 = 8;

    #[derive(Clone, Copy, Debug)]
    enum Stop {
        Shutdown,
        Reaction,
        Query,
    }

    fn yaml(pipe: &str) -> String {
        format!(
            r#"
version: 1
instance: {{id: unread-channel}}
stateStores:
  main: {{kind: drasi.state-store/rocksdb, config: {{path: indexes}}}}
sources:
  source: {{kind: test.source/durable-query-input}}
continuousModels:
  kept:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [source]
    config: {{query: "MATCH (n:Item) RETURN n.value AS value"}}
reactions:
  watch: {{kind: drasi.reaction/application, completion: accepted, inputs: [{{from: kept, pipe: {pipe}}}]}}
"#
        )
    }

    /// An instance over `directory` whose `watch` reaction hands changes to
    /// a channel of capacity 1, kept in `outputs`.
    async fn instance(
        yaml: &str,
        directory: &std::path::Path,
        outputs: &Outputs,
    ) -> Result<(DrasiLib, Arc<FedInputFactory>)> {
        let store = Arc::new(RedbConfigurationStore::new(
            directory.join("config.redb"),
            [31; 32],
        )?);
        let input = Arc::new(FedInputFactory::new()?);
        let mut factories = lib_integration_tests::query_registry();
        factories.register(input.clone())?;
        let mut plugins = drasi_host_sdk::PluginRegistry::new();
        plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_state_store_rocksdb::provider::plugin()?,
        )?)?;
        let resources = drasi_host_sdk::management::HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_storage_root(directory);
        let outputs = outputs.clone();
        let core = DrasiLib::builder()
            .with_component_factories(factories)
            .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_configuration_store(store)
            .with_application_component(
                "watch",
                move |context: drasi_lib::application::ApplicationContext| {
                    let (reaction, receiver) =
                        drasi_lib::application::ApplicationReaction::channel_for(
                            &context,
                            std::num::NonZeroUsize::new(1).expect("capacity"),
                        )?;
                    outputs.lock().expect("outputs").push(receiver);
                    Ok(ConstructedComponent::reaction(Box::new(reaction)))
                },
            )
            .with_definition_yaml(yaml)
            .build()
            .await?;
        start_all(&core, &["source", "kept", "watch"]).await?;
        Ok((core, input))
    }

    /// Every value the application can read from its channels now, in
    /// order of arrival.
    fn drain(outputs: &Outputs) -> Result<Vec<i64>> {
        let mut values = Vec::new();
        for output in outputs.lock().expect("outputs").iter_mut() {
            while let Ok(input) = output.try_recv() {
                let envelope = &input.envelope;
                if QueryChangeCodec::is_progress_only(envelope)
                    || QueryChangeCodec::is_snapshot(envelope)
                {
                    continue;
                }
                for row in QueryChangeCodec::to_query_result(envelope)?.results {
                    if let drasi_lib::query_results::ResultDiff::Add { data, .. } = row {
                        values.push(data["value"].as_i64().context("a value")?);
                    }
                }
            }
        }
        Ok(values)
    }

    /// Feeds [`CHANGES`] changes while the application reads nothing, stops
    /// as `stop` says, starts again and reads: returns every value read.
    async fn stuck_then_restarted(pipe: &str, stop: Stop) -> Result<Vec<i64>> {
        let directory = tempfile::tempdir()?;
        let outputs = Outputs::default();
        let yaml = yaml(pipe);
        let (core, input) = instance(&yaml, directory.path(), &outputs).await?;
        for value in 1..=CHANGES {
            input.send(value).await?;
        }
        // The query has evaluated every change; the reaction is stuck on
        // its full channel behind them.
        drasi_lib::test_support::results::wait_query_rows_by_name(
            &core,
            "kept",
            Duration::from_secs(15),
            |rows| rows.len() == CHANGES as usize,
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let bound = Duration::from_secs(10);
        let restarted = match stop {
            Stop::Shutdown => {
                tokio::time::timeout(bound, core.shutdown())
                    .await
                    .context("shutdown waited for the unread reaction")?
                    .result?;
                drop(input);
                let (core, _input) = instance(&yaml, directory.path(), &outputs).await?;
                core
            }
            Stop::Reaction => {
                tokio::time::timeout(bound, core.stop_component("watch"))
                    .await
                    .context("the reaction's stop waited for its application")??;
                core.start_component("watch").await?;
                core
            }
            Stop::Query => {
                tokio::time::timeout(bound, core.stop_component("kept"))
                    .await
                    .context("the query's stop waited for the unread reaction")??;
                core.start_component("kept").await?;
                core
            }
        };
        // The application reads again, until nothing more arrives.
        let mut values = Vec::new();
        let mut quiet = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while quiet < 50 && tokio::time::Instant::now() < deadline {
            let read = drain(&outputs)?;
            quiet = if read.is_empty() { quiet + 1 } else { 0 };
            values.extend(read);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        restarted.shutdown().await.result?;
        Ok(values)
    }

    // A channel reaction completes on acceptance, so it reads only memory
    // pipes: a durable pipe requires explicit acknowledgement, which the
    // definition refuses for it (drasi_contracts validate_reaction_completion).
    const PIPE: &str = "{capacity: 64}";

    async fn exactly_once(stop: Stop) -> Result<()> {
        let mut values = stuck_then_restarted(PIPE, stop).await?;
        values.sort_unstable();
        assert_eq!(
            values,
            (1..=CHANGES).collect::<Vec<_>>(),
            "{stop:?}: every change exactly once"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_stop_of_the_reaction_loses_and_repeats_nothing() -> Result<()> {
        exactly_once(Stop::Reaction).await
    }

    #[tokio::test]
    async fn a_stop_of_its_query_loses_and_repeats_nothing() -> Result<()> {
        exactly_once(Stop::Query).await
    }

    /// Shutdown ends the process's memory pipes: the application keeps what
    /// its channel accepted, the changes still in the pipe go with it, and
    /// the next instance's reaction, a new volatile subscriber without a
    /// snapshot input, starts at the query's live position. Nothing arrives
    /// twice.
    #[tokio::test]
    async fn shutdown_keeps_what_the_application_accepted_and_repeats_nothing() -> Result<()> {
        let values = stuck_then_restarted(PIPE, Stop::Shutdown).await?;
        assert_eq!(values, [1]);
        Ok(())
    }
}
