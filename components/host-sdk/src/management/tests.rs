// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;
use std::num::NonZeroUsize;

fn entry(value: serde_json::Value) -> ResourceEntry {
    serde_json::from_value(value).expect("resource entry")
}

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
    let durable = QosChannelDefinition {
        durable: true,
        ..definition.clone()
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
            json!({"kind":"qos","channel":definition.settings(None)}),
            ResourceRole::StateStore,
            false,
        ),
        (
            json!({"kind":"qos","channel":durable.settings(None),"provider":"unavailable"}),
            ResourceRole::StateStore,
            true,
        ),
        (
            json!({"kind":"retainedHistory","capacity":4,"retention":"backpressure","durable":false}),
            ResourceRole::StateStore,
            false,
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
        previous.resource_configurations.insert(id, entry(recipe));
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
        Arc::new(drasi_index_rocksdb::testing::provider(directory.path())),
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
    let group_recipe =
        entry(json!({"kind":"sharedStorage","provider":"disk","component":query.as_str()}));
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("query/out")?,
        capacity: const { NonZeroUsize::new(4).expect("capacity") },
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let recipe = entry(
        json!({"kind":"sharedQos","channel":definition.settings(None),
        "recovery":{"kind":"replay","failureScope":drasi_core::interface::FailureMode::ProcessRestart,"receiptCapacity":8}}),
    );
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
    let QosRecoveryOptions::Admission(options) =
        QosRecoveryOptions::from_entry(&config, "actual-instance", "actual-graph")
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
    assert!(
        QosRecoveryOptions::from_entry(&config, "actual-instance", "actual-graph")
            .validate(&volatile)
            .is_err()
    );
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
        Arc::new(drasi_index_rocksdb::testing::provider(directory.path())),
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
    let mut recipe = entry(json!({
        "kind":"qos", "channel":definition.settings(None), "provider":"disk",
        "recovery":{"kind":"admission","component":component_id(77).as_str(),
            "failureScope":drasi_core::interface::FailureMode::ProcessRestart,
            "maxProducers":2,"receiptsPerProducer":4}
    }));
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
    let ResourceEntry::Qos { recovery, .. } = &mut recipe else {
        anyhow::bail!("qos entry");
    };
    *recovery = None;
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
    let recipe = |indexes: &ResourceId| {
        entry(
            json!({"kind":"sourceProgress","component":query.as_str(),"indexes":indexes.as_str()}),
        )
    };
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
        serde_json::to_value(recipe(&volatile_indexes))?,
    ] {
        let Ok(forged) = serde_json::from_value::<ResourceEntry>(forged) else {
            continue;
        };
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
            &ResourceEntry::QueryCatalog {},
        )
        .await?;
    handle.get::<QueryResultsCatalog>()?;
    assert!(serde_json::from_value::<ResourceEntry>(
        json!({"kind":"queryCatalog","graph":"other"})
    )
    .is_err());
    Ok(())
}

fn host_resources() -> Result<HostManagementResources> {
    HostManagementResources::new(
        &crate::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )
}

fn declaration(id: &str, role: ResourceRole) -> Result<ResourceSpecification> {
    Ok(ResourceSpecification {
        id: ResourceId::try_new(id)?,
        role,
        ownership: ResourceOwnership::Graph,
        binding: id.into(),
    })
}

fn memory_store() -> ResourceHandle {
    QueryIndexProviderResource::handle(
        ResourceRole::IndexBackend,
        Arc::new(drasi_core::graph::InMemoryIndexProvider),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn kinds_the_host_does_not_resolve_are_refused_by_name() -> Result<()> {
    let resolver = host_resources()?;
    let specification = declaration("resource", ResourceRole::Component)?;
    for entry in [
        ResourceEntry::custom("acme.storage/vault", json!({}))?,
        ResourceEntry::Inspection {},
        ResourceEntry::ConfigurationJournal {},
        ResourceEntry::Scheduling {
            component: component_id(1),
        },
    ] {
        let Err(error) = resolver
            .resolve("instance", "graph", &specification, &entry)
            .await
        else {
            anyhow::bail!("kind {} must be refused", entry.kind_name());
        };
        let refusal = error
            .downcast_ref::<drasi_lib::management::UnsupportedResourceEntry>()
            .expect("typed refusal");
        assert_eq!(refusal.kind, entry.kind_name());
        assert_eq!(refusal.resolved_by_drasi_lib, entry.resolved_by_drasi_lib());
        assert!(error.to_string().contains(entry.kind_name()), "{error}");
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn processing_resolves_over_its_index_dependency_with_its_publication() -> Result<()> {
    let resolver = host_resources()?;
    let specification = declaration("processing", ResourceRole::StateStore)?;
    let store = memory_store();
    let entry = ResourceEntry::Processing {
        publication: QueryPublicationMode::NonAtomic,
    };
    let handle = resolver
        .resolve_with_dependencies(
            "instance",
            "graph",
            &specification,
            &entry,
            &BTreeMap::from([(ResourceId::try_new("store")?, store.clone())]),
        )
        .await?;
    let processing = handle.get::<crate::plugins::PluginProcessingResource>()?;
    assert_eq!(processing.publication(), QueryPublicationMode::NonAtomic);
    assert!(processing.provider().is_volatile());
    assert_eq!(handle.capabilities(), store.capabilities());
    // The store is the entry's single, required dependency.
    assert!(resolver
        .resolve("instance", "graph", &specification, &entry)
        .await
        .is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_progress_opens_over_its_index_dependency() -> Result<()> {
    let resolver = host_resources()?;
    let specification = declaration("progress", ResourceRole::IndexBackend)?;
    let handle = resolver
        .resolve_with_dependencies(
            "instance",
            "graph",
            &specification,
            &ResourceEntry::DeliveryProgress {
                component: component_id(5),
            },
            &BTreeMap::from([(ResourceId::try_new("store")?, memory_store())]),
        )
        .await?;
    handle.get::<DeliveryProgressResource>()?;
    assert!(handle.has_cleanup());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn the_configuration_entry_holds_no_secrets() -> Result<()> {
    assert!(serde_json::from_value::<ResourceEntry>(
        json!({"kind":"configuration","secrets":{"token":"literal"}})
    )
    .is_err());
    let handle = host_resources()?
        .resolve(
            "instance",
            "graph",
            &declaration("configuration", ResourceRole::SecretStore)?,
            &ResourceEntry::Configuration {},
        )
        .await?;
    let resolver = handle.get::<ConfigurationResolverResource>()?;
    let Err(error) = resolver.0.resolve("secret:token").await else {
        anyhow::bail!("the configuration entry resolves no secret");
    };
    assert!(error.to_string().contains("secretStore"), "{error}");
    assert_eq!(
        resolver
            .0
            .resolve_optional("env:DRASI_TEST_UNSET_CONFIGURATION_VALUE")
            .await?,
        None
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn application_providers_resolve_the_entries_that_name_them() -> Result<()> {
    let secrets = Arc::new(HostConfigurationResolver::new().with_secret("token", "t0ken"));
    let indexes: Arc<dyn drasi_core::graph::IndexProvider> =
        Arc::new(drasi_core::graph::InMemoryIndexProvider);
    let resolver = host_resources()?
        .with_application_provider("vault", ApplicationProvider::SecretStore(secrets))?
        .with_application_provider("main", ApplicationProvider::Indexes(indexes.clone()))?;
    assert!(host_resources()?
        .with_application_provider(
            ENVIRONMENT_RESOLVER,
            ApplicationProvider::Indexes(indexes.clone())
        )
        .is_err());
    let store = declaration("vault", ResourceRole::SecretStore)?;
    let entry = ResourceEntry::SecretStore {
        provider: ProviderReference::Instance("vault".into()),
    };
    let mut desired = drasi_lib::management::DesiredInstance::default().topology;
    desired.resources.push(store.clone());
    desired
        .resource_configurations
        .insert(store.id.clone(), entry.clone());
    resolver.validate_transition(&desired, &desired)?;
    let handle = resolver
        .resolve("instance", "graph", &store, &entry)
        .await?;
    assert!(!handle.has_cleanup(), "the program keeps owning its object");
    assert_eq!(
        handle
            .get::<ConfigurationResolverResource>()?
            .0
            .resolve("secret:token")
            .await?,
        json!("t0ken")
    );
    let handle = resolver
        .resolve(
            "instance",
            "graph",
            &declaration("main", ResourceRole::IndexBackend)?,
            &ResourceEntry::Indexes {
                provider: ProviderReference::Instance("main".into()),
                implementation: None,
                configuration_version: None,
                temporary: false,
            },
        )
        .await?;
    assert!(Arc::ptr_eq(
        &handle.get::<QueryIndexProviderResource>()?.0,
        &indexes
    ));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn memory_indexes_keep_element_history_when_archive_is_enabled() -> Result<()> {
    let resolver = host_resources()?;
    let specification = declaration("memory", ResourceRole::IndexBackend)?;
    let mut archived = Vec::new();
    for enable_archive in [false, true] {
        let handle = resolver
            .resolve(
                "instance",
                "graph",
                &specification,
                &ResourceEntry::MemoryIndexes { enable_archive },
            )
            .await?;
        let indexes = handle
            .get::<QueryIndexProviderResource>()?
            .0
            .create_indexes("graph", &component_id(9))
            .await?;
        // An element index without its archive refuses past-value reads.
        archived.push(
            indexes
                .indexes()
                .archive_index
                .get_element_as_at(&drasi_core::models::ElementReference::new("s", "e"), 1)
                .await
                .is_ok(),
        );
    }
    assert_eq!(archived, [false, true]);
    Ok(())
}

/// A durable channel or history on a store a definition declares is kept in
/// the store's `indexes` resource, its single dependency, not in a named
/// host provider.
#[tokio::test(flavor = "current_thread")]
async fn journals_on_a_declared_store_are_kept_in_its_resource() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resolver = host_resources()?;
    let store_id = ResourceId::try_new("storage/main")?;
    let store = QueryIndexProviderResource::handle(
        ResourceRole::IndexBackend,
        Arc::new(drasi_index_rocksdb::testing::provider(directory.path())),
    );
    let stores = BTreeMap::from([(store_id.clone(), store)]);
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("source/out")?,
        capacity: const { NonZeroUsize::new(4).expect("capacity") },
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let channel = ResourceEntry::Qos {
        channel: definition.settings(None),
        provider: None,
        recovery: None,
    };
    let journal = declaration("journal", ResourceRole::StateStore)?;
    let source = drasi_lib::graph::GraphChangeCodec::encode_futures_due(
        StreamId::try_new("source/out")?,
        1,
        chrono::Utc::now(),
    )?;
    {
        let handle = resolver
            .resolve_with_dependencies("instance", "graph", &journal, &channel, &stores)
            .await?;
        let qos = handle.get::<QosChannel>()?;
        assert_eq!(qos.publish(&source).await?.position(), Some(1));
        qos.shutdown().await?;
    }
    // The channel reopens from the store with what it accepted.
    let handle = resolver
        .resolve_with_dependencies("instance", "graph", &journal, &channel, &stores)
        .await?;
    let qos = handle.get::<QosChannel>()?;
    assert_eq!(qos.progress().await?.accepted, 1);
    qos.shutdown().await?;
    // Without its store, or with the store of a volatile channel, the entry
    // is refused.
    assert!(resolver
        .resolve("instance", "graph", &journal, &channel)
        .await
        .is_err());
    let volatile = ResourceEntry::Qos {
        channel: QosChannelDefinition {
            durable: false,
            ..definition
        }
        .settings(None),
        provider: None,
        recovery: None,
    };
    assert!(resolver
        .resolve_with_dependencies("instance", "graph", &journal, &volatile, &stores)
        .await
        .is_err());

    let history = ResourceEntry::RetainedHistory {
        capacity: const { NonZeroUsize::new(8).expect("capacity") },
        retention: drasi_contracts::resources::QosRetention::PruneOldest,
        durable: true,
    };
    let declared = declaration("history", ResourceRole::StateStore)?;
    let handle = resolver
        .resolve_with_dependencies("instance", "graph", &declared, &history, &stores)
        .await?;
    let retained = handle.get::<RetainedStoreResource>()?;
    assert!(retained.0.durable());
    assert_eq!(retained.0.capacity().get(), 8);
    assert_eq!(retained.0.retention_policy(), RetentionPolicy::PruneOldest);
    assert!(handle.has_cleanup());
    retained.0.shutdown().await?;
    let memory = resolver
        .resolve(
            "instance",
            "graph",
            &declared,
            &ResourceEntry::RetainedHistory {
                capacity: const { NonZeroUsize::new(8).expect("capacity") },
                retention: drasi_contracts::resources::QosRetention::Backpressure,
                durable: false,
            },
        )
        .await?;
    assert!(!memory.get::<RetainedStoreResource>()?.0.durable());

    // The transition check applies the same rule before acceptance.
    let mut desired = drasi_lib::management::DesiredInstance::default().topology;
    for (declared, entry) in [(journal.clone(), channel), (declared.clone(), history)] {
        desired.resources.push(declared.clone());
        desired
            .resource_configurations
            .insert(declared.id.clone(), entry);
    }
    let empty = drasi_lib::management::DesiredInstance::default().topology;
    assert!(resolver.validate_transition(&empty, &desired).is_err());
    for id in [&journal.id, &declared.id] {
        desired.resource_dependencies.insert(
            id.clone(),
            BTreeMap::from([(store_id.clone(), ResourceRole::IndexBackend)]),
        );
    }
    resolver.validate_transition(&empty, &desired)?;
    Ok(())
}

/// The allow-list of a reaction's current-output readers holds no state, so
/// a change of what it allows, as when the reaction's inputs change,
/// recreates it; an entry that holds state is refused.
#[test]
fn a_changed_output_reader_allow_list_is_recreated() -> Result<()> {
    let resolver = host_resources()?;
    let readers = declaration("readers", ResourceRole::OutputCatalogue)?;
    let mut desired = drasi_lib::management::DesiredInstance::default().topology;
    desired.resources.push(readers.clone());
    desired.resource_configurations.insert(
        readers.id.clone(),
        ResourceEntry::OutputSnapshots(drasi_contracts::resources::OutputSnapshots {
            outputs: Vec::new(),
            timeout_ms: 1000,
            max_readers: 1,
        }),
    );
    let plan = resolver.plan_update(&readers.id, &desired, &desired)?;
    assert_eq!(plan.mode, ComponentUpdateMode::Recreate);
    assert_eq!(plan.data, ComponentUpdateData::Preserve);

    let store = declaration("main", ResourceRole::IndexBackend)?;
    desired.resources.push(store.clone());
    desired.resource_configurations.insert(
        store.id.clone(),
        ResourceEntry::Indexes {
            provider: ProviderReference::Instance("main".into()),
            implementation: None,
            configuration_version: None,
            temporary: false,
        },
    );
    assert!(resolver.plan_update(&store.id, &desired, &desired).is_err());
    Ok(())
}
