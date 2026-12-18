// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_core::{
    graph::{StateStore, Transaction},
    interface::FailureMode,
    models::ElementValue,
};
use drasi_state_store_rocksdb::provider::RocksDbGraphStateStore;
use std::path::Path;

const GRAPH: &str = "plugin-delivery-reaction";

#[tokio::test]
async fn disposing_an_unstarted_delivery_reaction_releases_constructor_owned_storage(
) -> anyhow::Result<()> {
    let plugin = plugin()?;
    let directory = tempfile::tempdir()?;
    let provider = provider(directory.path())?;
    let factory = factory(&plugin, sdk::DeliveryReactionMode::Transactional);
    let component_id = ComponentId::try_new("ad3878c1-f442-4990-b613-779cb3900083")?;
    let mut first = factory
        .create_delivery_reaction(
            component_id.clone(),
            json!({"mode": "normal"}),
            scope(),
            provider.clone(),
            options(),
            Vec::new(),
        )
        .await?;
    first
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    first
        .dispose(&drasi_lib::test_support::lifecycle_contexts::dispose())
        .await?;
    assert!(first
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    let mut second = factory
        .create_delivery_reaction(
            component_id,
            json!({"mode": "normal"}),
            scope(),
            provider,
            options(),
            Vec::new(),
        )
        .await?;
    second
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    second
        .dispose(&drasi_lib::test_support::lifecycle_contexts::dispose())
        .await?;
    Ok(())
}

mod handoff;

struct BatchSource {
    descriptor: ComponentDescriptor,
    input: Option<ChangeEnvelope>,
}
#[async_trait]
impl Component for BatchSource {
    /// Its batch carries a restart-stable producer identity.
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceDeclaration::origin_outputs(&self.descriptor, true).claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Source for BatchSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self.input.take().map(|envelope| OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out").unwrap(),
            envelope,
        }))
    }
}
pub(in crate::plugins) fn plugin() -> anyhow::Result<Arc<PluginLibrary>> {
    Ok(unsafe {
        PluginLibrary::from_entry_points(
            drasi_plugin_metadata,
            drasi_plugin_entry,
            crate::plugins::EntryPoints {
                delivery_reaction: Some(drasi_plugin_delivery_reaction),
                ..super::foreign_entry_points()
            },
        )
    }?)
}
pub(in crate::plugins) fn id(value: u128) -> ComponentId {
    component_id(value)
}
pub(in crate::plugins) fn scope() -> sdk::wire::Scope {
    sdk::wire::Scope {
        instance_id: GRAPH.into(),
        graph_id: GRAPH.into(),
        generation: 1,
    }
}
pub(in crate::plugins) fn options() -> DeliveryOptions {
    DeliveryOptions {
        scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
        max_streams: NonZeroUsize::new(2).unwrap(),
        receipts_per_stream: NonZeroUsize::new(2).unwrap(),
    }
}
pub(in crate::plugins) fn provider(path: &Path) -> anyhow::Result<Arc<dyn StateStore>> {
    Ok(Arc::new(RocksDbGraphStateStore::new(
        path,
        drasi_state_store_rocksdb::testing::options_with_budget(16 << 20),
    )))
}
pub(in crate::plugins) fn factory(
    plugin: &PluginLibrary,
    mode: sdk::DeliveryReactionMode,
) -> Arc<PluginComponentFactory> {
    plugin
        .factories()
        .iter()
        .find(|factory| factory.metadata().capabilities.services.delivery_reaction == Some(mode))
        .unwrap()
        .clone()
}

pub(in crate::plugins) async fn initialized_delivery_reaction(
    factory: &PluginComponentFactory,
    id: ComponentId,
    configuration: serde_json::Value,
    scope: sdk::wire::Scope,
    provider: Arc<dyn StateStore>,
    options: DeliveryOptions,
) -> anyhow::Result<PluginDeliveryReactionProxy> {
    let mut delivery_reaction = factory
        .create_delivery_reaction(id, configuration, scope, provider, options, Vec::new())
        .await?;
    delivery_reaction
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    Ok(delivery_reaction)
}

pub(in crate::plugins) fn batch() -> anyhow::Result<InputEnvelope> {
    let source = id(77);
    let producer: GraphProducerIdentity = serde_json::from_value(json!({
        "construction_scope": GRAPH,
        "graph_id": GRAPH,
        "component_id": source.as_str(),
        "stream": "out",
        "incarnation": 1,
        "persistent": true
    }))?;
    let changes = (0..3)
        .map(|index| SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &index.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: 1,
                },
                properties: ElementPropertyMap::from(json!({"value": index})),
            },
        })
        .collect::<Vec<_>>();
    let mut envelope = GraphChangeCodec::derive_changes(
        &super::envelope(&id(77), 1),
        &changes,
        producer.stream().clone(),
        1,
    )?;
    GraphProducerProgress::annotate(&mut envelope, &producer, 1)?;
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
}
fn effects(path: &Path) -> anyhow::Result<(usize, usize, usize)> {
    Ok(rusqlite::Connection::open(path)?.query_row(
        "SELECT (SELECT count(*) FROM effects), count(*), count(DISTINCT id) FROM attempts",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?)
}
async fn count(provider: &dyn StateStore) -> anyhow::Result<Option<ElementValue>> {
    let delivery_reaction = id(423);
    let transaction =
        Transaction::try_new(provider.create_indexes(GRAPH, &delivery_reaction).await?)?;
    let prefix: String = delivery_reaction
        .as_str()
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let reference = ElementReference::new(&format!("transaction-step/{prefix}/values"), "count");
    let element = transaction
        .run(async {
            Ok(transaction
                .resources()
                .indexes()
                .element_index
                .get_element(&reference)
                .await?)
        })
        .await?;
    let value = match element.as_deref() {
        Some(Element::Node { properties, .. }) => properties.get("value").cloned(),
        None => None,
        _ => anyhow::bail!("invalid fixture state"),
    };
    transaction.shutdown().await?;
    Ok(value)
}
async fn external_reconstruction(plugin: &PluginLibrary) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let destination = directory.path().join("effects.db");
    let provider = provider(&directory.path().join("progress"))?;
    let factory = factory(plugin, sdk::DeliveryReactionMode::External);
    assert!(factory.create_component(id(423), json!({})).is_err());
    for mode in ["fail-second", "retry-once", "normal"] {
        let mut delivery_reaction = initialized_delivery_reaction(
            factory.as_ref(),
            id(423),
            json!({"path":destination, "mode":mode}),
            scope(),
            provider.clone(),
            options(),
        )
        .await?;
        delivery_reaction
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        let mut result = delivery_reaction.handle(batch()?).await;
        if mode == "retry-once" {
            // The transient failure crosses the ABI classified; delivering
            // the same input again, as the graph does, resumes after the
            // completed prefix with the same operation keys.
            let error = result.expect_err("transient first attempt");
            assert!(matches!(
                drasi_contracts::delivery_failure_class(&error),
                Some(drasi_contracts::DeliveryFailureClass::Transient { .. })
            ));
            result = delivery_reaction.handle(batch()?).await;
        }
        let progress = delivery_reaction.progress().await?;
        if mode == "fail-second" {
            assert!(result.is_err());
            assert_eq!(progress[0].completed_operations, 1);
            assert_eq!(progress[0].handled_sequence, 0);
            assert!(delivery_reaction.handle(batch()?).await.is_err());
        } else {
            result?;
            assert_eq!(progress[0].completed_operations, 3);
            assert_eq!(progress[0].handled_sequence, 1);
        }
        delivery_reaction
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
    }
    // Second operation repeated after an uncertain destination response, with the same key.
    assert_eq!(effects(&destination)?, (3, 4, 3));
    Ok(())
}
async fn transactional_reconstruction(plugin: &PluginLibrary) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = provider(directory.path())?;
    let factory = factory(plugin, sdk::DeliveryReactionMode::Transactional);
    for (mode, expected) in [("fail-second", 1), ("normal", 3), ("normal", 3)] {
        let mut delivery_reaction = initialized_delivery_reaction(
            factory.as_ref(),
            id(423),
            json!({"mode":mode}),
            scope(),
            provider.clone(),
            options(),
        )
        .await?;
        delivery_reaction
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        let result = delivery_reaction.handle(batch()?).await;
        if mode == "fail-second" {
            assert!(result.is_err());
        } else {
            result?;
        }
        assert_eq!(
            delivery_reaction.progress().await?[0].completed_operations,
            expected
        );
        delivery_reaction
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!(
            count(provider.as_ref()).await?,
            Some(ElementValue::Integer(expected as i64))
        );
    }
    Ok(())
}

/// `onPermanentFailure: skip` across the ABI: a settled skip advances the
/// runner's ledger and reports the input as permanently failed (the graph
/// then acknowledges and counts it); a replay repeats nothing. A delivery reaction
/// that settles a skip while declaring `stall`, or cannot settle under
/// `skip`, fails the node instead of leaving unfinished progress behind.
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_skip_is_settled_once_and_enforced_against_the_declaration(
) -> anyhow::Result<()> {
    use drasi_contracts::{failure_kind, FailureKind};
    let plugin = plugin()?;
    let factory = factory(plugin.as_ref(), sdk::DeliveryReactionMode::External);
    for (policy, mode, settled) in [
        ("skip", "skip-second", true),
        ("stall", "skip-second", false),
        ("skip", "fail-second", false),
    ] {
        let directory = tempfile::tempdir()?;
        let destination = directory.path().join("effects.db");
        let mut delivery_reaction = initialized_delivery_reaction(
            factory.as_ref(),
            id(423),
            json!({"path": destination, "mode": mode, "onPermanentFailure": policy}),
            scope(),
            provider(&directory.path().join("progress"))?,
            options(),
        )
        .await?;
        delivery_reaction
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        let error = delivery_reaction.handle(batch()?).await.unwrap_err();
        if settled {
            assert_eq!(
                drasi_contracts::delivery_failure_class(&error),
                Some(drasi_contracts::DeliveryFailureClass::Permanent)
            );
            assert!(error.chain().any(|cause| matches!(
                cause.downcast_ref::<DeliveryError>(),
                Some(DeliveryError::Skipped { skipped: 1, .. })
            )));
            let progress = delivery_reaction.progress().await?;
            assert_eq!(progress[0].completed_operations, 3);
            assert_eq!(progress[0].handled_sequence, 1);
            delivery_reaction.handle(batch()?).await?;
            assert_eq!(
                effects(&destination)?.0,
                2,
                "operations 0 and 2 applied once"
            );
        } else {
            assert_eq!(
                failure_kind(&error),
                Some(FailureKind::Permanent),
                "{policy}/{mode}: {error:#}"
            );
            assert!(
                delivery_reaction.handle(batch()?).await.is_err(),
                "the node is fenced"
            );
        }
        delivery_reaction
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_external_retry_and_partial_reconstruction() -> anyhow::Result<()> {
    external_reconstruction(plugin()?.as_ref()).await
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_transactional_state_and_completion_commit_together() -> anyhow::Result<()>
{
    transactional_reconstruction(plugin()?.as_ref()).await
}
/// Deleting a delivery reaction erases its delivery progress and its
/// transactional business state, also when its plugin declares no state of
/// its own; a reaction created again with the same ID starts empty.
#[tokio::test(flavor = "current_thread")]
async fn deleting_a_delivery_reaction_erases_its_progress_and_state() -> anyhow::Result<()> {
    let plugin = plugin()?;
    let directory = tempfile::tempdir()?;
    let provider = provider(directory.path())?;
    let factory = factory(&plugin, sdk::DeliveryReactionMode::Transactional);
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({"mode": "normal"}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    delivery_reaction.handle(batch()?).await?;
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(
        count(provider.as_ref()).await?,
        Some(ElementValue::Integer(3))
    );
    delivery_reaction
        .dispose(&drasi_lib::test_support::lifecycle_contexts::erase())
        .await?;
    drop(delivery_reaction);
    assert_eq!(count(provider.as_ref()).await?, None, "state erased");
    let mut again = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({"mode": "normal"}),
        scope(),
        provider,
        options(),
    )
    .await?;
    assert!(again.progress().await?.is_empty(), "progress erased");
    again
        .dispose(&drasi_lib::test_support::lifecycle_contexts::dispose())
        .await?;
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_separate_library_preserves_both_completion_modes() -> anyhow::Result<()>
{
    let plugin = crate::plugins::factory::tests::recovery_fixture()?;
    external_reconstruction(&plugin).await?;
    transactional_reconstruction(&plugin).await
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_ignored_state_errors_cannot_commit() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = provider(directory.path())?;
    let plugin = plugin()?;
    let factory = factory(plugin.as_ref(), sdk::DeliveryReactionMode::Transactional);
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({"mode":"ignore-state-error"}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    assert!(delivery_reaction.handle(batch()?).await.is_err());
    assert_eq!(
        delivery_reaction.progress().await?[0].completed_operations,
        0
    );
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(count(provider.as_ref()).await?, None);
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_cancelled_transaction_requires_cleanup_and_replays() -> anyhow::Result<()>
{
    let directory = tempfile::tempdir()?;
    let signal = directory.path().join("entered");
    let provider = provider(&directory.path().join("progress"))?;
    let factory = factory(plugin()?.as_ref(), sdk::DeliveryReactionMode::Transactional);
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({"mode":"pending", "signal":signal}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    {
        let handle = delivery_reaction.handle(batch()?);
        tokio::pin!(handle);
        tokio::select! {
            result = &mut handle => panic!("pending handler completed: {result:?}"),
            entered = tokio::time::timeout(Duration::from_secs(10), async {
                while !signal.exists() { tokio::task::yield_now().await; }
            }) => { entered?; }
        }
    }
    assert!(delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(count(provider.as_ref()).await?, None);
    let mut replacement = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    replacement
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    replacement.handle(batch()?).await?;
    replacement
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(
        count(provider.as_ref()).await?,
        Some(ElementValue::Integer(3))
    );
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_cannot_reinterpret_existing_handling_mode() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = provider(&directory.path().join("progress"))?;
    let plugin = plugin()?;
    let external = factory(&plugin, sdk::DeliveryReactionMode::External);
    let mut delivery_reaction = initialized_delivery_reaction(
        external.as_ref(),
        id(423),
        json!({"path":directory.path().join("effects.db")}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    delivery_reaction.handle(batch()?).await?;
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    let transactional = factory(&plugin, sdk::DeliveryReactionMode::Transactional);
    let mut delivery_reaction = initialized_delivery_reaction(
        transactional.as_ref(),
        id(423),
        json!({}),
        scope(),
        provider,
        options(),
    )
    .await?;
    assert!(delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}
#[test]
fn delivery_reaction_malformed_negotiation_rejects_before_entry() {
    static ENTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    unsafe extern "C" fn entry(_: *mut abi::PluginHandle) -> abi::Status {
        ENTERED.store(true, Ordering::Release);
        abi::Status::ok()
    }
    unsafe extern "C" fn extension() -> *const abi::delivery_reaction::PluginDeliveryReaction {
        static TABLE: abi::delivery_reaction::PluginDeliveryReaction =
            abi::delivery_reaction::PluginDeliveryReaction {
                header: abi::Header::new::<abi::delivery_reaction::PluginDeliveryReaction>(),
                inspect: None,
                begin: None,
                end_batch: None,
            };
        &TABLE
    }
    assert!(unsafe {
        PluginLibrary::from_entry_points(
            drasi_plugin_metadata,
            entry,
            crate::plugins::EntryPoints {
                delivery_reaction: Some(extension),
                ..super::foreign_entry_points()
            },
        )
    }
    .is_err());
    assert!(!ENTERED.load(Ordering::Acquire));
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_graph_factory_requires_and_resolves_delivery_resource(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let factory = factory(plugin()?.as_ref(), sdk::DeliveryReactionMode::External);
    let mut specification =
        factory.specification(id(423), json!({"path":directory.path().join("effects.db")}))?;
    assert!(factory.validate(&specification).is_err());
    let resource = ResourceId::try_new("delivery")?;
    specification
        .dependencies
        .insert("delivery".into(), vec![resource.clone()]);
    factory.validate(&specification)?;
    // A reaction that does not declare Host-owned delivery refuses the binding.
    let plain = super::plugin().factories()[2].clone();
    let mut plain_specification = plain.specification(id(424), json!({}))?;
    plain_specification
        .dependencies
        .insert("delivery".into(), vec![resource.clone()]);
    let error = plain
        .validate(&plain_specification)
        .expect_err("an undeclared delivery reaction binding is refused");
    assert!(error.to_string().contains("'delivery'"), "{error:#}");
    let mut graph = Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "delivery".into(),
        })?
        .provide_resource(
            resource,
            ResourceHandle::new(
                ResourcePurpose::StateStore,
                Arc::new(DeliveryReactionResource {
                    provider: provider(&directory.path().join("progress"))?,
                    options: options(),
                }),
            )
            .with_claims(persistent_store_claims()),
        )?
        .component(ComponentName::try_new("reaction")?, specification, factory)
        .source(
            ComponentName::try_new("source")?,
            Box::new(BatchSource {
                descriptor: ComponentDescriptor::try_new(
                    id(77),
                    vec![super::port(PortDirection::Output)],
                )?,
                input: Some(batch()?.envelope),
            }),
        )
        .bind_stream(
            Endpoint::new(id(77), PortId::try_new("out")?),
            StreamId::try_new("out")?,
        )
        .connect(
            EdgeDefinition::new(
                Endpoint::new(id(77), PortId::try_new("out")?),
                Endpoint::new(id(423), PortId::try_new("in")?),
            ),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()?;
    graph.start()?.await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if effects(&directory.path().join("effects.db"))? == (3, 3, 3) {
                break anyhow::Ok(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    graph.shutdown().await?;
    assert_eq!(effects(&directory.path().join("effects.db"))?, (3, 3, 3));
    Ok(())
}

/// A delivery reaction's describer declares its keyed inputs; behind an
/// in-memory query the exactly-once edge fails on the delivery reaction node while
/// both nodes stay, and `atLeastOnce` binds.
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_edges_follow_described_delivery() -> anyhow::Result<()> {
    for (configuration, compatible) in [
        (json!({}), false),
        (json!({"deliveryGuarantee": "atLeastOnce"}), true),
    ] {
        let directory = tempfile::tempdir()?;
        let factory = factory(plugin()?.as_ref(), sdk::DeliveryReactionMode::External);
        let mut configuration = configuration;
        configuration["path"] = json!(directory.path().join("effects.db"));
        let mut specification = factory.specification(id(424), configuration)?;
        let delivery = ResourceId::try_new("delivery")?;
        specification
            .dependencies
            .insert("delivery".into(), vec![delivery.clone()]);
        let queries = super::bootstrap_node::query_factory();
        let mut query = queries.specification_from_config(
            id(78),
            json!({"query": "MATCH (n:items) RETURN n.id AS id", "stream": "query/out"}).into(),
        )?;
        let memory = ResourceId::try_new("memory")?;
        query
            .dependencies
            .insert("indexes".into(), vec![memory.clone()]);
        let edge = EdgeDefinition::new(
            Endpoint::new(id(78), PortId::try_new("out")?),
            Endpoint::new(id(424), PortId::try_new("in")?),
        );
        let mut graph = Graph::builder(GRAPH)
            .declare_resource(ResourceSpecification {
                id: delivery.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "delivery".into(),
            })?
            .provide_resource(
                delivery,
                ResourceHandle::new(
                    ResourcePurpose::StateStore,
                    Arc::new(DeliveryReactionResource {
                        provider: provider(&directory.path().join("progress"))?,
                        options: options(),
                    }),
                )
                .with_claims(persistent_store_claims()),
            )?
            .declare_resource(ResourceSpecification {
                id: memory.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "memory".into(),
            })?
            .provide_resource(
                memory,
                QueryStateStoreResource::handle(
                    ResourcePurpose::StateStore,
                    Arc::new(drasi_core::graph::InMemoryStateStore),
                ),
            )?
            .source(
                ComponentName::try_new("feed")?,
                Box::new(BatchSource {
                    descriptor: ComponentDescriptor::try_new(
                        id(77),
                        vec![super::port(PortDirection::Output)],
                    )?,
                    input: None,
                }),
            )
            .bind_stream(
                Endpoint::new(id(77), PortId::try_new("out")?),
                StreamId::try_new("feed/out")?,
            )
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(id(77), PortId::try_new("out")?),
                    Endpoint::new(id(78), PortId::try_new("in")?),
                ),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .component(ComponentName::try_new("query")?, query, queries)
            .bind_stream(edge.from.clone(), StreamId::try_new("query/out")?)
            .component(ComponentName::try_new("reaction")?, specification, factory)
            .connect(edge.clone(), Box::new(BoundedPipeConfig { capacity: 1 }))
            .build()?;
        let run = graph.run()?;
        let control = run.control();
        let (outcome, observed) = tokio::join!(run, async {
            control.deployment_report().await?;
            let mut changes = control.subscribe_observed();
            tokio::time::timeout(
                Duration::from_secs(10),
                changes.wait_for(|state| {
                    matches!(
                        state.relationships[&edge].binding,
                        BindingState::Bound | BindingState::Failed
                    )
                }),
            )
            .await??;
            let observed = control.observed();
            control.cancel();
            anyhow::Ok(observed)
        });
        assert!(matches!(outcome, Err(GraphError::Cancelled)), "{outcome:?}");
        graph.dispose().await?;
        let observed = observed?;
        let delivery_reaction = &observed.components[&id(424)];
        if compatible {
            assert_eq!(observed.relationships[&edge].binding, BindingState::Bound);
            assert!(delivery_reaction.failure.is_none(), "{delivery_reaction:?}");
        } else {
            assert_eq!(observed.relationships[&edge].binding, BindingState::Failed);
            let failure = delivery_reaction.failure.as_ref().expect("binding failure");
            assert_eq!(failure.phase, FailurePhase::Binding);
            assert_eq!(failure.disposition, FailureDisposition::Terminal);
            assert!(observed.components[&id(78)].failure.is_none());
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_panic_requires_reconstruction_after_cleanup() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let factory = factory(plugin()?.as_ref(), sdk::DeliveryReactionMode::Transactional);
    let provider = provider(directory.path())?;
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({"mode":"panic"}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    assert!(delivery_reaction.handle(batch()?).await.is_err());
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert!(delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(count(provider.as_ref()).await?, None);
    let mut replacement = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({}),
        scope(),
        provider,
        options(),
    )
    .await?;
    replacement
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    replacement.handle(batch()?).await?;
    replacement
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}

#[test]
fn delivery_reaction_factory_contract_rejects_acceptance_snapshot_and_independent_control() {
    let mut metadata = sdk::Factory::metadata(&super::delivery_reaction_fixture::Factory(
        sdk::DeliveryReactionMode::External,
    ));
    sdk::DeliveryReactionMode::External
        .validate_factory(&metadata)
        .unwrap();
    sdk::DeliveryReactionMode::Transactional
        .validate_factory(&metadata)
        .unwrap();
    metadata.capabilities.control = true;
    assert!(sdk::DeliveryReactionMode::Transactional
        .validate_factory(&metadata)
        .is_err());
    assert!(sdk::DeliveryReactionMode::External
        .validate_factory(&metadata)
        .is_ok());
    metadata.capabilities.control = false;
    metadata.capabilities.readiness = true;
    assert!(sdk::DeliveryReactionMode::Transactional
        .validate_factory(&metadata)
        .is_err());
    metadata.capabilities.readiness = false;
    metadata.capabilities.snapshot_inputs = vec![metadata.ports[0].id().clone()];
    assert!(sdk::DeliveryReactionMode::External
        .validate_factory(&metadata)
        .is_err());
    metadata.capabilities.snapshot_inputs.clear();
    metadata.completion = Some(ReactionCompletion::Accepted);
    assert!(sdk::DeliveryReactionMode::External
        .validate_factory(&metadata)
        .is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_recipe_preserves_progress_and_isolates_instance_owners(
) -> anyhow::Result<()> {
    use crate::management::HostManagementResources;
    use drasi_lib::management::ManagementResourceResolver;
    let directory = tempfile::tempdir()?;
    let plugin = crate::plugins::factory::tests::recovery_fixture()?;
    let resolver = HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_state_store("disk", provider(directory.path())?)?;
    let indexes = ResourceSpecification {
        id: ResourceId::try_new("indexes")?,
        purpose: ResourcePurpose::StateStore,
        ownership: ResourceOwnership::Graph,
        binding: "indexes".into(),
    };
    let delivery_reaction = ResourceSpecification {
        id: ResourceId::try_new("delivery")?,
        purpose: ResourcePurpose::StateStore,
        ownership: ResourceOwnership::Graph,
        binding: "delivery".into(),
    };
    let recipe: drasi_lib::graph::ResourceEntry =
        serde_json::from_value(json!({"kind":"deliveryReaction",
        "maxStreams":2,"receiptsPerStream":2}))?;
    assert!(resolver
        .resolve(GRAPH, GRAPH, &delivery_reaction, &recipe)
        .await
        .is_err());
    for (instance, existing) in [(GRAPH, false), ("another-instance", false), (GRAPH, true)] {
        let dependency = resolver
            .resolve(
                instance,
                GRAPH,
                &indexes,
                &serde_json::from_value(json!({"kind":"stateStore","provider":"disk"}))?,
            )
            .await?;
        let binding = resolver
            .resolve_with_dependencies(
                instance,
                GRAPH,
                &delivery_reaction,
                &recipe,
                &BTreeMap::from([(indexes.id.clone(), dependency)]),
            )
            .await?;
        let resource = binding.get::<DeliveryReactionResource>()?;
        assert_eq!(
            count(resource.provider.as_ref()).await?,
            existing.then_some(ElementValue::Integer(3))
        );
        let mut scope = scope();
        scope.instance_id = instance.into();
        let factory = factory(&plugin, sdk::DeliveryReactionMode::Transactional);
        let mut reaction = initialized_delivery_reaction(
            factory.as_ref(),
            id(423),
            json!({}),
            scope,
            resource.provider.clone(),
            resource.options.clone(),
        )
        .await?;
        reaction
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        reaction.handle(batch()?).await?;
        reaction
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        assert_eq!(
            count(resource.provider.as_ref()).await?,
            Some(ElementValue::Integer(3))
        );
    }
    Ok(())
}

struct ObservedProvider {
    inner: Arc<dyn StateStore>,
    closed: Arc<AtomicUsize>,
    weakened: std::sync::atomic::AtomicBool,
    hold: Arc<std::sync::atomic::AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
}
struct ObservedCleanup {
    inner: Arc<dyn drasi_core::graph::BundleCleanup>,
    closed: Arc<AtomicUsize>,
    hold: Arc<std::sync::atomic::AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
}
#[async_trait]
impl drasi_core::graph::BundleCleanup for ObservedCleanup {
    fn cancel(&self) {
        self.inner.cancel();
    }
    async fn shutdown(&self) -> std::result::Result<(), drasi_core::interface::IndexError> {
        self.entered.notify_one();
        if self.hold.load(Ordering::Acquire) {
            std::future::pending::<()>().await;
        }
        self.inner.shutdown().await?;
        self.closed.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}
#[async_trait]
impl StateStore for ObservedProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_core_types::ComponentId,
    ) -> std::result::Result<drasi_core::graph::IndexBundle, drasi_core::interface::IndexError>
    {
        let indexes = self.inner.create_indexes(graph, component).await?;
        let cleanup = Arc::new(ObservedCleanup {
            inner: indexes.cleanup().unwrap().clone(),
            closed: self.closed.clone(),
            hold: self.hold.clone(),
            entered: self.entered.clone(),
        });
        let indexes = indexes.with_cleanup(cleanup);
        Ok(if self.weakened.load(Ordering::Acquire) {
            indexes.with_durability(drasi_core::interface::StorageDurability::VOLATILE)
        } else {
            indexes
        })
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        self.inner.durability()
    }
}
fn observed(path: &Path) -> anyhow::Result<Arc<ObservedProvider>> {
    Ok(Arc::new(ObservedProvider {
        inner: provider(path)?,
        closed: Arc::new(AtomicUsize::new(0)),
        weakened: std::sync::atomic::AtomicBool::new(false),
        hold: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        entered: Arc::new(tokio::sync::Notify::new()),
    }))
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_rejected_construction_awaits_acquired_storage_cleanup(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = observed(directory.path())?;
    let factory = factory(plugin()?.as_ref(), sdk::DeliveryReactionMode::Transactional);
    provider.weakened.store(true, Ordering::Release);
    assert!(factory
        .create_delivery_reaction(
            id(423),
            json!({}),
            scope(),
            provider.clone(),
            options(),
            Vec::new()
        )
        .await
        .is_err());
    assert_eq!(provider.closed.load(Ordering::Acquire), 1);
    provider.weakened.store(false, Ordering::Release);
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(provider.closed.load(Ordering::Acquire), 2);
    Ok(())
}
#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_cancelled_stop_retains_storage_until_cleanup_completes(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = observed(directory.path())?;
    let plugin = plugin()?;
    let factory = factory(plugin.as_ref(), sdk::DeliveryReactionMode::Transactional);
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    provider.hold.store(true, Ordering::Release);
    {
        let stop_context = drasi_lib::test_support::lifecycle_contexts::stop();
        let stop = delivery_reaction.stop(&stop_context);
        tokio::pin!(stop);
        tokio::select! {
            result = &mut stop => panic!("cleanup unexpectedly finished: {result:?}"),
            entered = tokio::time::timeout(Duration::from_secs(10), provider.entered.notified()) => { entered?; }
        }
    }
    assert_eq!(provider.closed.load(Ordering::Acquire), 0);
    assert!(delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    provider.hold.store(false, Ordering::Release);
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(provider.closed.load(Ordering::Acquire), 1);
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    delivery_reaction.handle(batch()?).await?;
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(provider.closed.load(Ordering::Acquire), 2);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_weakened_restart_retains_rejected_storage_for_cleanup(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = observed(directory.path())?;
    let plugin = plugin()?;
    let factory = factory(plugin.as_ref(), sdk::DeliveryReactionMode::Transactional);
    let mut delivery_reaction = initialized_delivery_reaction(
        factory.as_ref(),
        id(423),
        json!({}),
        scope(),
        provider.clone(),
        options(),
    )
    .await?;
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    provider.weakened.store(true, Ordering::Release);
    assert!(delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    assert_eq!(provider.closed.load(Ordering::Acquire), 1);
    provider.hold.store(true, Ordering::Release);
    {
        let stop_context = drasi_lib::test_support::lifecycle_contexts::stop();
        let stop = delivery_reaction.stop(&stop_context);
        tokio::pin!(stop);
        tokio::select! {
            biased;
            result = &mut stop => panic!("cleanup unexpectedly finished: {result:?}"),
            entered = tokio::time::timeout(Duration::from_secs(10), provider.entered.notified()) => { entered?; }
        }
    }
    assert!(delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    provider.hold.store(false, Ordering::Release);
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(provider.closed.load(Ordering::Acquire), 2);
    provider.weakened.store(false, Ordering::Release);
    delivery_reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    delivery_reaction.handle(batch()?).await?;
    delivery_reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}

/// One live output of an in-memory query run: no persistent progress, a
/// per-run incarnation in its recovery identity.
fn volatile_batch(incarnation: u64) -> anyhow::Result<InputEnvelope> {
    use drasi_core_types::evaluation::{
        context::QueryPartEvaluationContext, variable_value::VariableValue,
    };
    let query = id(78);
    let mut envelope = QueryChangeCodec::encode_evaluation(
        None,
        &query,
        SystemMetadata::new(StreamId::try_new("query/out")?, 1),
        &ResultNodeProjector::try_new("test/plugin-delivery-reaction-volatile/out", None)?,
        &(0..3)
            .map(|index| QueryPartEvaluationContext::Adding {
                after: [("value".into(), VariableValue::Integer(index.into()))].into(),
                row_signature: index as u64 + 1,
            })
            .collect::<Vec<_>>(),
        QueryOutputMetadata {
            query_id: query.clone(),
            input_origin: None,
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0)
                .ok_or_else(|| anyhow::anyhow!("timestamp"))?,
            metadata: Default::default(),
            profiling: None,
        },
    )?
    .ok_or_else(|| anyhow::anyhow!("volatile output"))?;
    let identity: QueryRecoveryIdentity = serde_json::from_value(json!({
        "construction_scope": GRAPH, "graph_id": GRAPH, "query_id": query.as_str(),
        "configuration_hash": 7, "incarnation": incarnation
    }))?;
    identity.annotate(&mut envelope, &query)?;
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_reaction_delivers_volatile_queries_only_at_least_once_by_opt_in(
) -> anyhow::Result<()> {
    const RUN: u64 = 1_700_000_000_000_001;
    let directory = tempfile::tempdir()?;
    let plugin = plugin()?;
    let factory = factory(plugin.as_ref(), sdk::DeliveryReactionMode::External);
    let destination = directory.path().join("effects.db");
    // Declared exactly-once: an envelope without a durable producer identity
    // is a permanent, typed failure, never a silent at-least-once downgrade
    // (SPA-7). Nothing was opened, so no cleanup is required.
    let mut strict = initialized_delivery_reaction(
        factory.as_ref(),
        id(431),
        json!({"path": destination}),
        scope(),
        provider(&directory.path().join("strict"))?,
        options(),
    )
    .await?;
    strict
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let error = strict
        .handle(volatile_batch(RUN)?)
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("the volatile input must be refused"))?;
    assert_eq!(
        drasi_contracts::delivery_failure_class(&error),
        Some(drasi_contracts::DeliveryFailureClass::Permanent),
        "{error:#}"
    );
    assert!(
        format!("{error:#}").contains("lacks the producer identity that ExactlyOnce"),
        "{error:#}"
    );
    strict.handle(batch()?).await?;
    strict
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert_eq!(
        effects(&destination)?,
        (3, 3, 3),
        "only the persistent batch ran"
    );

    // Declared at-least-once: every input is delivered without the host
    // ledger, in order, whatever identity the producer carries.
    let opted_destination = directory.path().join("opted.db");
    let mut opted = initialized_delivery_reaction(
        factory.as_ref(),
        id(432),
        json!({"path": opted_destination, "deliveryGuarantee": "atLeastOnce"}),
        scope(),
        provider(&directory.path().join("opted"))?,
        options(),
    )
    .await?;
    opted
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    opted.handle(volatile_batch(RUN)?).await?;
    opted.handle(volatile_batch(RUN)?).await?;
    assert!(opted.progress().await?.is_empty(), "no host-local ledger");
    // The declared guarantee alone selects the mode: a durable producer's
    // input is also delivered at least once, deduplicated by the destination.
    opted.handle(batch()?).await?;
    assert!(opted.progress().await?.is_empty(), "no host-local ledger");
    opted
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    // At least once: the retry reached the plugin with the same per-run
    // operation identities (9 attempts, 6 distinct effects).
    assert_eq!(effects(&opted_destination)?, (6, 9, 6));
    Ok(())
}

/// What a persistent state store provides, for a resource a test builds by
/// hand over one: `persistence` and the two storage services.
pub(super) fn persistent_store_claims() -> Vec<drasi_contracts::Claim> {
    drasi_contracts::state_store_claims(
        drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART,
    )
}

#[test]
fn delivery_reaction_factories_declare_their_keyed_inputs() -> anyhow::Result<()> {
    use drasi_plugin_sdk::contracts::DeliveryGuarantee;
    let plugin = plugin()?;
    let external = factory(plugin.as_ref(), sdk::DeliveryReactionMode::External);
    let transactional = factory(plugin.as_ref(), sdk::DeliveryReactionMode::Transactional);
    // The kind's lists cross the boundary with the laws applied; the Host
    // adds the requirements of the `delivery` slot it binds: the tracking
    // survives a restart and keeps its ledger by key.
    let delivery = [
        drasi_contracts::Claim::slot(drasi_contracts::Capability::Persistence, "delivery"),
        drasi_contracts::Claim::slot(drasi_contracts::Capability::KeyValueState, "delivery"),
    ];
    for factory in [&external, &transactional] {
        assert_eq!(
            drasi_lib::graph::ComponentFactory::kind_capabilities(factory.as_ref()),
            delivery
                .iter()
                .cloned()
                .fold(
                    sdk::wire::kind_lists::delivery_reaction(),
                    drasi_contracts::KindCapabilities::with_requires
                )
                .with_laws()
        );
    }
    let describe = |factory: &PluginComponentFactory, configuration: serde_json::Value| {
        let specification = factory.specification(id(433), configuration.clone())?;
        let request = sdk::wire::CreateRequest {
            id: id(433),
            implementation: specification.implementation.clone(),
            configuration_version: specification.configuration_version,
            configuration,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        };
        let declaration = factory.declare_request(
            &request,
            &specification.descriptor,
            Default::default(),
            &[],
        )?;
        anyhow::Ok(
            declaration
                .claims()
                .input_guarantee(&PortId::try_new("in")?),
        )
    };
    for (configuration, delivery) in [
        (json!({}), DeliveryGuarantee::ExactlyOnce),
        (
            json!({"deliveryGuarantee": "exactlyOnce"}),
            DeliveryGuarantee::ExactlyOnce,
        ),
        (
            json!({"deliveryGuarantee": "atLeastOnce"}),
            DeliveryGuarantee::AtLeastOnce,
        ),
    ] {
        assert_eq!(
            describe(&external, configuration.clone())?,
            Some(delivery),
            "{configuration}"
        );
        assert_eq!(
            describe(&transactional, configuration)?,
            Some(DeliveryGuarantee::ExactlyOnce)
        );
    }
    Ok(())
}
