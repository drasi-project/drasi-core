// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Seeding an instance from a graph definition at build (8.1): memory and
//! durable stores, instance settings, application components built by the
//! program's constructors, temporary stores and the host's provider registry.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_core::models::{ElementMetadata, ElementReference, SourceChange};
use drasi_lib::application::{
    ApplicationContext, ApplicationReaction, ApplicationSource, ApplicationSourceHandle,
    PropertyMapBuilder,
};
use drasi_lib::definition::{ProviderDescriptor, ResourceRole};
use drasi_lib::graph::*;
use drasi_lib::management::{DesiredInstance, SeedOutcome};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use serde_json::{json, Value};
use tokio::sync::mpsc;

const PIPELINE: &str = r#"
version: 1
parameters:
  CAPACITY: {default: 8}
instance:
  id: seeded
  allowExternalComponentIds: true
  shutdownTimeoutMs: 30000
defaults:
  pipeCapacity: ${param:CAPACITY}
stateStores:
  history: {kind: drasi.state-store/memory, config: {enableArchive: true}}
sources:
  orders: {kind: drasi.source/application, description: Orders from the program.}
continuousModels:
  relay: {kind: drasi.continuous-model/application, inputs: [orders]}
reactions:
  audit: {kind: drasi.reaction/application, completion: accepted, inputs: [relay], stateStore: history}
"#;

/// What each constructor call received.
#[derive(Default)]
struct Calls {
    contexts: Mutex<Vec<(String, ComponentId, BTreeMap<PortId, StreamId>, bool)>>,
    sources: Mutex<Vec<ApplicationSourceHandle>>,
    reactions: Mutex<Vec<mpsc::Receiver<InputEnvelope>>>,
    /// Constructor calls to fail before succeeding.
    failures: Mutex<usize>,
}

impl Calls {
    fn record(&self, context: &ApplicationContext) {
        self.contexts.lock().expect("calls").push((
            context.name.to_string(),
            context.component_id.clone(),
            context.streams.clone(),
            context.state_store.is_some(),
        ));
    }

    fn of(&self, name: &str) -> Vec<(ComponentId, BTreeMap<PortId, StreamId>, bool)> {
        self.contexts
            .lock()
            .expect("calls")
            .iter()
            .filter(|(each, ..)| each == name)
            .map(|(_, id, streams, storage)| (id.clone(), streams.clone(), *storage))
            .collect()
    }
}

/// A continuous model that forwards one record per input on its own stream.
struct Relay {
    descriptor: ComponentDescriptor,
    stream: StreamId,
}

#[async_trait]
impl Component for Relay {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl ContinuousModel for Relay {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let sequence = input.envelope.system().sequence();
        let envelope = GraphChangeCodec::encode_change(
            SourceChange::Delete {
                metadata: ElementMetadata {
                    reference: ElementReference::new("relay", &sequence.to_string()),
                    labels: Arc::from([]),
                    effective_from: sequence,
                },
            },
            self.stream.clone(),
            sequence,
            None,
        )?;
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope,
        }])
    }
}

/// The host's resolver, which resolves the memory stores a definition
/// declares.
fn resources() -> Arc<drasi_host_sdk::management::HostManagementResources> {
    Arc::new(
        drasi_host_sdk::management::HostManagementResources::new(
            &drasi_host_sdk::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )
        .expect("host resources"),
    )
}

fn with_constructors(builder: DrasiLibBuilder, calls: &Arc<Calls>) -> DrasiLibBuilder {
    with_reaction_named(builder, calls, "audit")
}

/// The constructors, with the reaction's supplied under `reaction`.
fn with_reaction_named(
    builder: DrasiLibBuilder,
    calls: &Arc<Calls>,
    reaction: &str,
) -> DrasiLibBuilder {
    let (source, relay, audit) = (calls.clone(), calls.clone(), calls.clone());
    builder
        .with_management_resources(resources())
        .with_application_component("orders", move |context: ApplicationContext| {
            source.record(&context);
            let (component, handle) = ApplicationSource::channel_for(
                &context,
                NonZeroUsize::new(8).context("capacity")?,
            )?;
            source.sources.lock().expect("calls").push(handle);
            Ok(ConstructedComponent::source(Box::new(component)))
        })
        .with_application_component("relay", move |context: ApplicationContext| {
            relay.record(&context);
            let stream = context.stream("out").context("the relay's stream")?.clone();
            Ok(ConstructedComponent::continuous_model(Box::new(Relay {
                descriptor: context.descriptor().clone(),
                stream,
            })))
        })
        .with_application_component(reaction, move |context: ApplicationContext| {
            audit.record(&context);
            {
                let mut failures = audit.failures.lock().expect("calls");
                if *failures > 0 {
                    *failures -= 1;
                    anyhow::bail!("not yet");
                }
            }
            let (component, receiver) = ApplicationReaction::channel_for(
                &context,
                NonZeroUsize::new(8).context("capacity")?,
            )?;
            audit.reactions.lock().expect("calls").push(receiver);
            Ok(ConstructedComponent::reaction(Box::new(component)))
        })
}

fn id(desired: &DesiredInstance, name: &str) -> anyhow::Result<ComponentId> {
    desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .with_context(|| format!("no component {name}"))
}

/// The capacity of the pipe from `from` to `to`.
fn capacity(desired: &DesiredInstance, from: &str, to: &str) -> anyhow::Result<usize> {
    let (from, to) = (id(desired, from)?, id(desired, to)?);
    desired
        .topology
        .relationships
        .iter()
        .find(|edge| edge.definition.from.component == from && edge.definition.to.component == to)
        .and_then(|edge| match edge.pipe {
            DesiredPipe::Bounded { capacity } => Some(capacity),
            _ => None,
        })
        .context("a bounded pipe")
}

/// Starts the instance and carries one record from the source to the
/// reaction.
async fn carries(core: &DrasiLib, calls: &Calls) -> anyhow::Result<()> {
    carries_to(core, calls, "audit").await
}

/// As [`carries`], with the reaction named `reaction`.
async fn carries_to(core: &DrasiLib, calls: &Calls, reaction: &str) -> anyhow::Result<()> {
    core.start().await?;
    for name in ["orders", "relay", reaction] {
        core.graph_control()?
            .component_handle_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    let source = calls
        .sources
        .lock()
        .expect("calls")
        .last()
        .cloned()
        .context("the source was built")?;
    let mut reaction = calls
        .reactions
        .lock()
        .expect("calls")
        .pop()
        .context("the reaction was built")?;
    source
        .send_node_insert(
            "order-1",
            vec!["Order"],
            PropertyMapBuilder::new().with_integer("total", 7).build(),
        )
        .await?;
    let received = reaction.recv().await.context("the reaction closed")?;
    let desired = core.configuration()?.desired;
    assert_eq!(
        received.envelope.system().stream().as_str(),
        format!("{}/out", id(&desired, "relay")?)
    );
    Ok(())
}

async fn memory_seeding() -> anyhow::Result<()> {
    let calls = Arc::new(Calls::default());
    *calls.failures.lock().expect("calls") = 1;
    let core = with_constructors(DrasiLib::builder().with_definition_yaml(PIPELINE), &calls)
        .build()
        .await?;
    assert_eq!(core.seed_outcome(), SeedOutcome::Seeded { revision: 1 });
    let desired = core.configuration()?.desired;
    assert_eq!(core.id(), "seeded");
    // The reaction's constructor fails once, when the instance is built. A
    // start request is not valid after a failed creation, so the start of
    // the instance retries the creation, and the instance then carries data.
    carries(&core, &calls).await?;
    // Each constructor receives the ID and streams DrasiLib assigned; the
    // reaction's constructor was called again after it failed.
    let orders = calls.of("orders");
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].0, id(&desired, "orders")?);
    assert_eq!(
        orders[0].1[&PortId::try_new("out")?].as_str(),
        format!("{}/out", orders[0].0)
    );
    let audit = calls.of("audit");
    assert_eq!(audit.len(), 2);
    assert!(audit.iter().all(|(id_, streams, storage)| *id_
        == id(&desired, "audit").expect("audit")
        && streams.is_empty()
        && *storage));
    // The whole desired instance was seeded in one request.
    assert!(desired.instance.is_some() && desired.defaults.is_some());
    assert!(desired.parameters.contains_key("CAPACITY"));
    assert_eq!(desired.providers.len(), 1);
    assert!(!desired.configuration.components.is_empty());
    assert_eq!(capacity(&desired, "orders", "relay")?, 8);
    core.shutdown().await.result?;

    // The same definition from a file.
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("graph.yaml");
    std::fs::write(&path, PIPELINE)?;
    let calls = Arc::new(Calls::default());
    let core = with_constructors(DrasiLib::builder().with_definition_file(&path), &calls)
        .build()
        .await?;
    assert!(matches!(core.seed_outcome(), SeedOutcome::Seeded { .. }));
    carries(&core, &calls).await?;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_memory_instance_seeds_from_yaml_and_from_a_file() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), memory_seeding())
        .await
        .context("the seeded instances did not carry data in time")?
}

/// `lib/spec/component_state.qnt`: the graph tries a failed creation again
/// by itself only up to its retry limit. Then the component stays failed
/// until a request, and a request starts the count again.
async fn retry_limit() -> anyhow::Result<()> {
    let calls = Arc::new(Calls::default());
    *calls.failures.lock().expect("calls") = usize::MAX;
    let core = with_constructors(DrasiLib::builder().with_definition_yaml(PIPELINE), &calls)
        .build()
        .await?;
    let name = ComponentName::try_new("audit")?;
    let audit = || -> anyhow::Result<ObservedComponent> {
        Ok(core
            .graph_control()?
            .component_handle_by_name(&name)?
            .observed()?)
    };
    // The reaction's constructor failed when the instance was built.
    assert_eq!(calls.of("audit").len(), 1);
    assert_eq!(audit()?.retries, 0);
    // Each reconciliation tries it again, up to the limit of five.
    for pass in 1..=8_usize {
        core.reconcile_desired_state().await?;
        let tried = pass.min(DEFAULT_RETRY_LIMIT as usize);
        assert_eq!(calls.of("audit").len(), 1 + tried, "pass {pass}");
        let observed = audit()?;
        assert_eq!(observed.retries as usize, tried, "pass {pass}");
        assert_eq!(observed.state(), LifecycleState::CreationFailed);
        assert!(observed.failure.is_some(), "the failure stays on record");
    }
    // A start request for the reaction is a request: the creation is tried
    // again although the graph's own retries are used up, and the count
    // starts again.
    anyhow::ensure!(
        core.start_component(name.as_str()).await.is_err(),
        "the creation still fails"
    );
    assert_eq!(calls.of("audit").len(), 2 + DEFAULT_RETRY_LIMIT as usize);
    assert_eq!(audit()?.retries, 0);
    // The graph tries again by itself, and the creation now passes.
    *calls.failures.lock().expect("calls") = 0;
    core.reconcile_desired_state().await?;
    assert_eq!(calls.of("audit").len(), 3 + DEFAULT_RETRY_LIMIT as usize);
    let observed = audit()?;
    assert_eq!(observed.retries, 1);
    assert!(observed.failure.is_none(), "{observed:?}");
    assert_ne!(observed.state(), LifecycleState::CreationFailed);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn the_graph_retries_a_failed_creation_up_to_its_limit() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), retry_limit())
        .await
        .context("the retries did not finish in time")?
}

#[tokio::test]
async fn constructors_must_match_the_declared_application_components() -> anyhow::Result<()> {
    let calls = Arc::new(Calls::default());
    let error = with_constructors(
        DrasiLib::builder().with_definition_yaml(PIPELINE.replace("audit:", "watch:")),
        &calls,
    )
    .build()
    .await
    .err()
    .context("a declared name without a constructor is refused")?;
    let message = format!("{error:#}");
    assert!(message.contains("reactions.watch.kind"), "{message}");
    assert!(
        message.contains("declares no application component `audit`"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn an_instance_id_of_another_instance_is_refused_and_builder_settings_override_for_the_process(
) -> anyhow::Result<()> {
    let calls = Arc::new(Calls::default());
    let error = with_constructors(
        DrasiLib::builder()
            .with_id("other")
            .with_definition_yaml(PIPELINE),
        &calls,
    )
    .build()
    .await
    .err()
    .context("a definition for another instance is refused")?;
    let message = format!("{error:#}");
    assert!(message.contains("instance.id"), "{message}");

    let core = with_constructors(
        DrasiLib::builder()
            .with_allow_external_component_ids(false)
            .with_definition_yaml(PIPELINE),
        &calls,
    )
    .build()
    .await?;
    assert!(!core.settings().allow_external_component_ids);
    let stored = core.configuration()?.desired.instance;
    assert_eq!(
        stored.and_then(|instance| instance.allow_external_component_ids),
        Some(true)
    );
    core.shutdown().await.result?;
    Ok(())
}

async fn open(
    path: &Path,
    definition: &str,
    parameters: BTreeMap<String, Value>,
    calls: &Arc<Calls>,
) -> anyhow::Result<DrasiLib> {
    let store = Arc::new(RedbConfigurationStore::new(path, [9; 32])?);
    Ok(with_constructors(
        DrasiLib::builder()
            .with_configuration_store(store)
            .with_parameters(parameters)
            .with_definition_yaml(definition),
        calls,
    )
    .build()
    .await?)
}

async fn durable_seeding() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("configuration.redb");
    let calls = Arc::new(Calls::default());
    let core = open(&path, PIPELINE, BTreeMap::new(), &calls).await?;
    assert_eq!(core.seed_outcome(), SeedOutcome::Seeded { revision: 1 });
    let seeded = core.configuration()?.desired;
    carries(&core, &calls).await?;
    core.shutdown().await.result?;

    // A later build keeps the stored configuration and ignores its
    // definition; this run's parameters still apply, and every constructor
    // is called again with the stored IDs.
    let other = PIPELINE.replace("shutdownTimeoutMs: 30000", "shutdownTimeoutMs: 1000");
    let calls = Arc::new(Calls::default());
    let core = open(
        &path,
        &other,
        BTreeMap::from([("CAPACITY".to_owned(), json!(16))]),
        &calls,
    )
    .await?;
    assert!(matches!(core.seed_outcome(), SeedOutcome::Stored { .. }));
    let reopened = core.configuration()?.desired;
    assert_eq!(reopened, seeded);
    carries(&core, &calls).await?;
    assert_eq!(calls.of("orders")[0].0, id(&seeded, "orders")?);
    let started = core.configuration()?.desired;
    assert_eq!(capacity(&started, "orders", "relay")?, 16);
    assert_eq!(started.instance, seeded.instance);
    assert_eq!(started.defaults, seeded.defaults);
    assert_eq!(started.parameters, seeded.parameters);
    assert_eq!(started.providers, seeded.providers);
    assert_eq!(
        started.configuration.components,
        seeded.configuration.components
    );
    core.shutdown().await.result?;
    Ok(())
}

/// Renames the application reaction with its ID, in a running durable
/// instance, then reopens the instance with a constructor for the new name
/// only.
async fn rename_in_place() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("configuration.redb");
    let calls = Arc::new(Calls::default());
    let core = open(&path, PIPELINE, BTreeMap::new(), &calls).await?;
    carries(&core, &calls).await?;
    let committed = core.configuration()?;
    let audit = id(&committed.desired, "audit")?;
    // The stored reaction does not name itself, so a rename with its ID is
    // the component's name alone.
    let mut renamed = committed.desired.clone();
    renamed
        .topology
        .components
        .iter_mut()
        .find(|component| component.descriptor.id() == &audit)
        .context("the reaction")?
        .name = ComponentName::try_new("watch")?;
    let change = drasi_lib::management::diff(&committed.desired, &renamed)?;
    assert_eq!(change.len(), 1, "{change:?}");
    core.supply_application_component("watch", |_: ApplicationContext| {
        anyhow::bail!("a rename does not construct the component again")
    })?;
    lib_integration_tests::apply_desired(&core, committed.revision, "rename-audit", renamed)
        .await?;
    core.reconcile_desired_state().await?;
    let watch = core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new("watch")?)?;
    assert_eq!(watch.id(), &audit);
    assert_eq!(calls.of("audit").len(), 1, "renamed in place, not rebuilt");
    core.shutdown().await.result?;

    // The next creation calls the constructor supplied under the new name,
    // with the same ID; the old name has none.
    let calls = Arc::new(Calls::default());
    let store = Arc::new(RedbConfigurationStore::new(&path, [9; 32])?);
    let core = with_reaction_named(
        DrasiLib::builder()
            .with_configuration_store(store)
            .with_definition_yaml(PIPELINE),
        &calls,
        "watch",
    )
    .build()
    .await?;
    carries_to(&core, &calls, "watch").await?;
    let built = calls.of("watch");
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].0, audit);
    assert!(calls.of("audit").is_empty());
    core.shutdown().await.result?;

    // A program that still supplies only the old name is refused, naming
    // both.
    let store = Arc::new(RedbConfigurationStore::new(&path, [9; 32])?);
    let error = with_constructors(
        DrasiLib::builder()
            .with_configuration_store(store)
            .with_definition_yaml(PIPELINE),
        &Arc::new(Calls::default()),
    )
    .build()
    .await
    .err()
    .context("the old name's constructor alone is refused")?;
    let message = format!("{error:#}");
    assert!(message.contains("no constructor for `watch`"), "{message}");
    assert!(
        message.contains("declares no application component `audit`"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn a_renamed_application_component_is_built_by_the_constructor_of_its_new_name(
) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(90), rename_in_place())
        .await
        .context("the renamed instance did not reopen in time")?
}

#[tokio::test]
async fn a_durable_instance_seeds_once_and_then_uses_its_stored_configuration() -> anyhow::Result<()>
{
    tokio::time::timeout(Duration::from_secs(90), durable_seeding())
        .await
        .context("the durable instance did not reopen in time")?
}

const TEMPORARY: &str = r#"
version: 1
stateStores:
  scratch: {kind: drasi.state-store/rocksdb, temporary: true}
reactions:
  keeper: {kind: drasi.reaction/application, completion: accepted, stateStore: scratch}
"#;

fn host() -> anyhow::Result<(
    drasi_lib::definition::ProviderRegistry,
    Arc<drasi_host_sdk::management::HostManagementResources>,
)> {
    let mut plugins = drasi_host_sdk::PluginRegistry::new();
    plugins.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_state_store_rocksdb::provider::plugin()?,
    )?)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    Ok((
        plugins.provider_registry()?.definition_registry()?,
        Arc::new(resources),
    ))
}

type Seen = Arc<Mutex<(Option<bool>, Vec<mpsc::Receiver<InputEnvelope>>)>>;

fn keeper(builder: DrasiLibBuilder, seen: &Seen) -> DrasiLibBuilder {
    let seen = seen.clone();
    builder.with_application_component("keeper", move |context: ApplicationContext| {
        let (component, receiver) =
            ApplicationReaction::channel_for(&context, NonZeroUsize::new(1).context("capacity")?)?;
        let mut seen = seen.lock().expect("seen");
        seen.0 = Some(context.state_store.is_some());
        seen.1.push(receiver);
        Ok(ConstructedComponent::reaction(Box::new(component)))
    })
}

async fn temporary_store() -> anyhow::Result<()> {
    let (registry, resources) = host()?;
    let seen: Seen = Arc::default();
    let builder = || {
        keeper(
            DrasiLib::builder()
                .with_provider_registry(registry.clone())
                .with_management_resources(resources.clone()),
            &seen,
        )
    };
    let error = builder()
        .with_definition_yaml(TEMPORARY)
        .build()
        .await
        .err()
        .context("a temporary store needs the temporary directory")?;
    assert!(
        format!("{error:#}").contains("stateStores.scratch.temporary"),
        "{error:#}"
    );
    let written = TEMPORARY.replace("temporary: true}", "temporary: true, config: {path: data}}");
    let directory = tempfile::tempdir()?;
    let error = builder()
        .with_temporary_directory(directory.path())
        .with_definition_yaml(written)
        .build()
        .await
        .err()
        .context("an author does not write a temporary store's location")?;
    assert!(
        format!("{error:#}").contains("stateStores.scratch.config.path"),
        "{error:#}"
    );

    let core = builder()
        .with_temporary_directory(directory.path())
        .with_definition_yaml(TEMPORARY)
        .build()
        .await?;
    core.start().await?;
    core.graph_control()?
        .component_handle_by_name(&ComponentName::try_new("keeper")?)?
        .wait_started()
        .await?;
    assert_eq!(seen.lock().expect("seen").0, Some(true));
    let runs: Vec<_> =
        std::fs::read_dir(directory.path())?.collect::<std::result::Result<_, _>>()?;
    assert_eq!(runs.len(), 1, "one subdirectory for this run");
    let store = runs[0].path().join("stores").join("state-store_scratch");
    assert!(store.is_dir(), "{} holds the store", store.display());
    core.shutdown().await.result?;
    assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_temporary_store_gets_a_fresh_subdirectory_removed_at_shutdown() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), temporary_store())
        .await
        .context("the temporary store did not open in time")?
}

/// A restored snapshot is a whole proposed state, matched at check point 1
/// (5.5) against this process: a snapshot with a temporary store, taken
/// where the program gave a temporary directory, is refused where it gives
/// none (M1.m), and the current state stays.
async fn restored_snapshot() -> anyhow::Result<()> {
    let (registry, resources) = host()?;
    let seen: Seen = Arc::default();
    let directory = tempfile::tempdir()?;
    let temporary = tempfile::tempdir()?;
    let path = directory.path().join("config.redb");
    let builder = || -> anyhow::Result<DrasiLibBuilder> {
        Ok(DrasiLib::builder()
            .with_provider_registry(registry.clone())
            .with_management_resources(resources.clone())
            .with_configuration_store(Arc::new(RedbConfigurationStore::new(&path, [9; 32])?)))
    };
    let core = keeper(builder()?, &seen)
        .with_temporary_directory(temporary.path())
        .with_definition_yaml(TEMPORARY)
        .build()
        .await?;
    core.save_snapshot("scratch").await?;
    core.apply(<drasi_lib::definition::GraphDefinition as drasi_lib::definition::GraphDefinitionExt>::from_yaml(
            "version: 1\n",
        )?)
    .await?;
    core.shutdown().await.result?;
    drop(core);

    let core = builder()?.build().await?;
    let revision = core.configuration()?.revision;
    let error = core
        .apply_snapshot("scratch")
        .expected_revision(revision)
        .request_id("restore")
        .await
        .err()
        .context("the snapshot's temporary store needs a temporary directory")?;
    let message = format!("{error:#}");
    assert!(
        message.contains("stateStores.scratch.temporary") && message.contains("[M1.m]"),
        "{message}"
    );
    assert_eq!(core.configuration()?.revision, revision);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_restored_snapshot_is_matched_against_this_process() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), restored_snapshot())
        .await
        .context("the snapshot was not restored in time")?
}

fn late_provider() -> anyhow::Result<ProviderDescriptor> {
    Ok(ProviderDescriptor {
        role: ResourceRole::StateStore,
        implementation: ImplementationIdentity::try_new("test.state-store/late-indexes", "1")?,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: BTreeMap::new(),
            allow_additional: false,
        },
        json_schema: None,
        kind_capabilities: Default::default(),
        declare: None,
        validate: None,
    })
}

#[tokio::test]
async fn a_provider_registered_after_build_is_visible_to_the_next_compile() -> anyhow::Result<()> {
    let text = "version: 1\nstateStores:\n  late: {kind: test.state-store/late-indexes}\n";
    let registry = drasi_lib::definition::ProviderRegistry::new();
    let first = DrasiLib::builder()
        .with_provider_registry(registry.clone())
        .build()
        .await?;
    let error = DrasiLib::builder()
        .with_provider_registry(registry.clone())
        .with_definition_yaml(text)
        .build()
        .await
        .err()
        .context("the kind is not registered yet")?;
    assert!(
        format!("{error:#}").contains("stateStores.late.kind"),
        "{error:#}"
    );
    // The host registers a factory with the running instance's registry.
    first.provider_registry().register(late_provider()?)?;
    let second = DrasiLib::builder()
        .with_provider_registry(registry)
        .with_definition_yaml(text)
        .build()
        .await?;
    assert_eq!(second.configuration()?.desired.providers.len(), 1);
    first.shutdown().await.result?;
    second.shutdown().await.result?;
    Ok(())
}
