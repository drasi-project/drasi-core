// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

#[test]
fn persistent_recipes_stay_protected_without_live_handles_and_fast_recipes_remain_editable(
) -> Result<()> {
    let resolver = HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("source/out")?,
        capacity: const { NonZeroUsize::new(4).expect("capacity") },
        durable: false,
        retention: RetentionPolicy::Backpressure,
    };
    let query = component_id(46);
    for (recipe, role, protected) in [
        (
            json!({"kind":"memoryIndexes"}),
            ResourceRole::IndexBackend,
            false,
        ),
        (
            json!({"kind":"indexes","provider":"unavailable"}),
            ResourceRole::IndexBackend,
            true,
        ),
        (
            json!({"kind":"sharedStorage","provider":"unavailable","component":query.as_str()}),
            ResourceRole::IndexBackend,
            true,
        ),
        (
            json!({"kind":"qos","definition":definition}),
            ResourceRole::StateStore,
            false,
        ),
        (
            json!({"kind":"qos","definition":definition,"provider":"unavailable"}),
            ResourceRole::StateStore,
            true,
        ),
    ] {
        let mut previous = drasi_lib::management::DesiredInstance::default().topology;
        let id = ResourceId::try_new("resource")?;
        previous.resources.push(ResourceSpecification {
            id: id.clone(),
            role,
            ownership: ResourceOwnership::Graph,
            binding: "resource".into(),
        });
        previous.resource_configurations.insert(id, recipe);
        resolver.validate_transition(&previous, &previous)?;
        let result = resolver.validate_transition(
            &previous,
            &drasi_lib::management::DesiredInstance::default().topology,
        );
        if protected {
            assert!(result
                .expect_err("retirement required")
                .is::<drasi_lib::management::RecoveryTransitionRequired>());
        } else {
            result?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn shared_recipes_require_actual_group_and_preserve_isolated_journal_identity() -> Result<()>
{
    let directory = tempfile::tempdir()?;
    let resolver = HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_index_provider(
        "disk",
        Arc::new(
            drasi_index_rocksdb::provider::RocksDbGraphIndexProvider::new(
                directory.path(),
                drasi_index_rocksdb::RocksIndexOptions::new(
                    false,
                    false,
                    drasi_index_rocksdb::RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
                ),
            ),
        ),
    )?;
    let group = ResourceSpecification {
        id: ResourceId::try_new("group")?,
        role: ResourceRole::IndexBackend,
        ownership: ResourceOwnership::Graph,
        binding: "group".into(),
    };
    let journal = ResourceSpecification {
        id: ResourceId::try_new("journal")?,
        role: ResourceRole::StateStore,
        ownership: ResourceOwnership::Graph,
        binding: "journal".into(),
    };
    let query = component_id(46);
    let group_recipe = json!({"kind":"sharedStorage","provider":"disk","component":query.as_str()});
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("query/out")?,
        capacity: const { NonZeroUsize::new(4).expect("capacity") },
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let recipe = json!({"kind":"sharedQos","definition":definition,
        "recovery":{"kind":"replay","failureScope":drasi_core::interface::FailureMode::ProcessRestart,"receiptCapacity":8}});
    assert!(resolver
        .resolve("first", "graph", &journal, &recipe)
        .await
        .is_err());
    let first = resolver
        .resolve("first", "graph", &group, &group_recipe)
        .await?;
    let second = resolver
        .resolve("second", "graph", &group, &group_recipe)
        .await?;
    let handle = resolver
        .resolve_with_dependencies(
            "first",
            "graph",
            &journal,
            &recipe,
            &BTreeMap::from([(group.id.clone(), first.clone())]),
        )
        .await?;
    let channel = handle.get::<QosChannel>()?;
    let identity = channel.output_journal_identity();
    assert!(identity.is_some());
    let pipe = definition
        .pipe(journal.id.clone(), "consumer", SubscriptionStart::Earliest)
        .with_shared_storage(group.id.clone());
    pipe.validate_resources(&BTreeMap::from([
        (group.id.clone(), first.clone()),
        (journal.id.clone(), handle.clone()),
    ]))?;
    assert!(pipe
        .validate_resources(&BTreeMap::from([
            (group.id.clone(), second.clone()),
            (journal.id.clone(), handle)
        ]))
        .is_err());
    let other = resolver
        .resolve_with_dependencies(
            "second",
            "graph",
            &journal,
            &recipe,
            &BTreeMap::from([(group.id.clone(), second.clone())]),
        )
        .await?
        .get::<QosChannel>()?;
    assert_ne!(other.output_journal_identity(), identity);
    channel.shutdown().await?;
    other.shutdown().await?;
    for handle in [first, second] {
        handle
            .get::<QueryIndexProviderResource>()?
            .0
            .transaction_group()
            .context("shared group")?
            .shutdown()
            .await?;
    }
    let reopened = resolver
        .resolve("first", "graph", &group, &group_recipe)
        .await?;
    let restored = resolver
        .resolve_with_dependencies(
            "first",
            "graph",
            &journal,
            &recipe,
            &BTreeMap::from([(group.id.clone(), reopened.clone())]),
        )
        .await?
        .get::<QosChannel>()?;
    assert_eq!(restored.output_journal_identity(), identity);
    restored.shutdown().await?;
    reopened
        .get::<QueryIndexProviderResource>()?
        .0
        .transaction_group()
        .context("shared group")?
        .shutdown()
        .await?;
    Ok(())
}

#[test]
fn recovery_recipes_bind_actual_scope_and_reject_identity_overrides() -> Result<()> {
    let source = component_id(77);
    let recipe = json!({
        "kind":"admission", "component":source.as_str(),
        "failureScope":drasi_core::interface::FailureMode::ProcessRestart,
        "maxProducers":2, "receiptsPerProducer":4
    });
    let config: QosRecoveryConfig = serde_json::from_value(recipe.clone())?;
    assert_eq!(serde_json::to_value(&config)?, recipe);
    let QosRecoveryOptions::Admission(options) = config.options("actual-instance", "actual-graph")
    else {
        anyhow::bail!("admission options");
    };
    assert_eq!(options.construction_scope, "actual-instance");
    assert_eq!(options.graph_id, "actual-graph");
    for field in ["constructionScope", "graphId", "persistent", "identity"] {
        let mut forged = recipe.clone();
        forged[field] = json!("forged");
        assert!(serde_json::from_value::<QosRecoveryConfig>(forged).is_err());
    }
    let mut oversized = options;
    oversized.max_producers = const { NonZeroUsize::new(1025).expect("invalid bound") };
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("source/out")?,
        capacity: const { NonZeroUsize::new(4).expect("capacity") },
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    assert!(QosRecoveryOptions::Admission(oversized)
        .validate(&definition)
        .is_err());
    let mut volatile = definition;
    volatile.durable = false;
    assert!(config
        .options("actual-instance", "actual-graph")
        .validate(&volatile)
        .is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn managed_admission_recipes_restore_receipts_and_isolate_instance_identity() -> Result<()> {
    use drasi_core::models::{ElementMetadata, ElementReference, SourceChange};
    let directory = tempfile::tempdir()?;
    let resolver = HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_index_provider(
        "disk",
        Arc::new(
            drasi_index_rocksdb::provider::RocksDbGraphIndexProvider::new(
                directory.path(),
                drasi_index_rocksdb::RocksIndexOptions::new(
                    false,
                    false,
                    drasi_index_rocksdb::RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
                ),
            ),
        ),
    )?;
    let specification = ResourceSpecification {
        id: ResourceId::try_new("channel")?,
        role: ResourceRole::StateStore,
        ownership: ResourceOwnership::Graph,
        binding: "channel".into(),
    };
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("source/out")?,
        capacity: const { NonZeroUsize::new(4).expect("capacity") },
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let mut recipe = json!({
        "kind":"qos", "definition":definition, "provider":"disk",
        "recovery":{"kind":"admission","component":component_id(77).as_str(),
            "failureScope":drasi_core::interface::FailureMode::ProcessRestart,
            "maxProducers":2,"receiptsPerProducer":4}
    });
    let event = GraphChangeCodec::encode_change(
        SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", "one"),
                labels: Arc::from([Arc::from("Node")]),
                effective_from: 1,
            },
        },
        definition.stream.clone(),
        1,
        None,
    )?;
    let mut sessions = Vec::new();
    for instance in ["first", "second"] {
        let handle = resolver
            .resolve(instance, "graph", &specification, &recipe)
            .await?;
        let channel = handle.get::<QosChannel>()?;
        let session = channel
            .register_producer(ComponentId::try_new(
                "aa374518-1a30-514a-9685-e7af374100c4",
            )?)
            .await?;
        let pipe = definition.pipe(
            specification.id.clone(),
            "consumer",
            SubscriptionStart::Earliest,
        );
        let resources = BTreeMap::from([(specification.id.clone(), handle)]);
        pipe.subscribe(&resources).await?;
        channel.admit(&session, 1, &event).await?;
        let mut connection = pipe.create_with_resources(&resources)?;
        let mut receiver = connection.pipe.take_receiver()?;
        let delivery = receiver.receive().await?.expect("admitted data");
        let progress =
            GraphProducerProgress::from_envelope(delivery.envelope())?.expect("producer identity");
        assert_eq!(progress.identity().construction_scope(), instance);
        assert_eq!(progress.identity().graph_id(), "graph");
        sessions.push(session);
        connection.control.cancel();
        channel.shutdown().await?;
    }
    assert_ne!(sessions[0].incarnation, sessions[1].incarnation);
    let handle = resolver
        .resolve("first", "graph", &specification, &recipe)
        .await?;
    let channel = handle.get::<QosChannel>()?;
    assert!(channel.admission_receipt(&sessions[0], 1).await?.is_some());
    assert!(channel.admission_receipt(&sessions[1], 1).await.is_err());
    assert_eq!(channel.progress().await?.accepted, 1);
    assert_eq!(channel.progress().await?.processed["consumer"], 0);
    channel.shutdown().await?;
    recipe.as_object_mut().expect("recipe").remove("recovery");
    assert!(resolver
        .resolve("first", "graph", &specification, &recipe)
        .await
        .is_err());
    Ok(())
}

/// Progress resources take their durability from the query's actual
/// index resource, never from the recipe: a durable PostgreSQL or SQLite
/// source can be wired only to progress whose query stores its
/// checkpoints durably.
#[tokio::test(flavor = "current_thread")]
async fn progress_recipes_create_distinct_owners_with_their_index_durability() -> Result<()> {
    use drasi_contracts::ResourceCapabilities;
    let resolver = HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let checkpoint = |id: &str| -> Result<ResourceSpecification> {
        Ok(ResourceSpecification {
            id: ResourceId::try_new(id)?,
            role: ResourceRole::Checkpoint,
            ownership: ResourceOwnership::Graph,
            binding: id.into(),
        })
    };
    let indexes = |capabilities| {
        ResourceHandle::new(
            ResourceRole::IndexBackend,
            Arc::new(drasi_lib::graph::QueryIndexProviderResource(Arc::new(
                drasi_core::graph::InMemoryIndexProvider,
            ))),
        )
        .with_capabilities(capabilities)
    };
    let durable_indexes = ResourceId::try_new("durable-indexes")?;
    let volatile_indexes = ResourceId::try_new("volatile-indexes")?;
    let index_deps =
        |id: &ResourceId, capabilities| BTreeMap::from([(id.clone(), indexes(capabilities))]);
    let specification = checkpoint("progress")?;
    let query = component_id(46);
    let recipe = |indexes: &ResourceId| json!({"kind":"sourceProgress","component":query.as_str(),"indexes":indexes.as_str()});
    let durable_deps = index_deps(&durable_indexes, ResourceCapabilities::DURABLE);
    let volatile_deps = index_deps(&volatile_indexes, ResourceCapabilities::VOLATILE);
    let first = resolver
        .resolve_with_dependencies(
            "first",
            "instance",
            &specification,
            &recipe(&durable_indexes),
            &durable_deps,
        )
        .await?;
    let second = resolver
        .resolve_with_dependencies(
            "second",
            "instance",
            &specification,
            &recipe(&volatile_indexes),
            &volatile_deps,
        )
        .await?;
    assert_eq!(first.capabilities(), ResourceCapabilities::DURABLE);
    assert_eq!(second.capabilities(), ResourceCapabilities::VOLATILE);
    let first_owner = first.get::<QuerySourceProgressResource>()?;
    let second_owner = second.get::<QuerySourceProgressResource>()?;
    assert_eq!(first_owner.0.graph_id(), "instance");
    assert_eq!(first_owner.0.query_id(), &query);
    assert!(!Arc::ptr_eq(&first_owner.0, &second_owner.0));

    // Durability claims, forged state and a missing or wrong index
    // dependency are all refused.
    for forged in [
        json!({"kind":"sourceProgress","component":"","indexes":"durable-indexes"}),
        json!({"kind":"sourceProgress","component":query.as_str()}),
        json!({"kind":"sourceProgress","component":query.as_str(),"indexes":"durable-indexes","persistent":true}),
        json!({"kind":"sourceProgress","component":query.as_str(),"indexes":"durable-indexes","ready":true}),
        json!({"kind":"sourceProgress","component":query.as_str(),"indexes":"durable-indexes","checkpoints":{}}),
        recipe(&volatile_indexes),
    ] {
        assert!(resolver
            .resolve_with_dependencies("first", "instance", &specification, &forged, &durable_deps)
            .await
            .is_err());
    }
    assert!(resolver
        .resolve(
            "first",
            "instance",
            &specification,
            &recipe(&durable_indexes)
        )
        .await
        .is_err());
    let wrong_role = ResourceSpecification {
        role: ResourceRole::StateStore,
        ..specification.clone()
    };
    assert!(resolver
        .resolve_with_dependencies(
            "first",
            "instance",
            &wrong_role,
            &recipe(&durable_indexes),
            &durable_deps,
        )
        .await
        .is_err());

    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn query_catalog_recipe_reconstructs_a_typed_catalog() -> Result<()> {
    let resolver = HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let specification = ResourceSpecification {
        id: ResourceId::try_new("results")?,
        role: ResourceRole::QueryCatalog,
        ownership: ResourceOwnership::Graph,
        binding: "results".into(),
    };
    let handle = resolver
        .resolve(
            "first",
            "instance",
            &specification,
            &json!({"kind":"queryCatalog"}),
        )
        .await?;
    handle.get::<QueryResultsCatalog>()?;
    assert!(resolver
        .resolve(
            "first",
            "instance",
            &specification,
            &json!({"kind":"queryCatalog","graph":"other"}),
        )
        .await
        .is_err());
    Ok(())
}
