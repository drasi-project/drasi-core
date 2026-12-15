// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_lib::graph::{
    ComponentAddition, ComponentDescriptor, ComponentId, ComponentName, ComponentRole,
    ComponentSpecification, ImplementationIdentity,
};
use drasi_lib::management::{AcceptedComponentIdentity, ComponentIdAllocation};

fn creation(id: ComponentId, digest: [u8; 32]) -> AcceptedComponentCreation {
    AcceptedComponentCreation {
        components: vec![AcceptedComponentIdentity {
            id: id.clone(),
            name: ComponentName::try_new("orders").unwrap(),
        }],
        allocations: vec![ComponentIdAllocation {
            requested: None,
            assigned: id,
        }],
        request_digest: digest,
    }
}

fn component_definition(id: ComponentId) -> Result<DesiredInstance> {
    let specification = ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(id, Vec::new())?,
        role: ComponentRole::Service,
        completion: None,
        implementation: ImplementationIdentity::try_new("identity.service/service", "1")?,
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::new(),
    };
    let mut desired = DesiredInstance::default();
    let component =
        ComponentAddition::declaration(ComponentName::try_new("orders")?, specification)
            .auto_start(false)
            .definition;
    let mut record = drasi_lib::management::ComponentRecord {
        description: Some("Orders.".into()),
        ..Default::default()
    };
    record.bindings.state_store = Some("main".into());
    record.bindings.identity = Some(drasi_lib::management::IdentityBinding::None);
    desired
        .configuration
        .components
        .insert(component.descriptor.id().clone(), record);
    desired.topology.components.push(component);
    desired.providers = vec![drasi_lib::management::DesiredProvider {
        name: "main".into(),
        role: drasi_contracts::definition::ResourceRole::StateStore,
        kind: "drasi.state-store/rocksdb".into(),
        version: None,
        description: None,
        temporary: Some(true),
        owner: None,
        context: BTreeMap::new(),
        config: Some(BTreeMap::from([(
            "path".into(),
            drasi_lib::graph::ConfigurationValue::Fallback {
                resource: drasi_lib::graph::ResourceId::try_new("environment")?,
                key: "env:DATA_PATH".into(),
                default: serde_json::json!("./data"),
            },
        )])),
    }];
    desired.defaults = Some(drasi_contracts::definition::Defaults {
        state_store: Some(drasi_contracts::definition::StateStoreDefault::All(
            "main".into(),
        )),
        ..Default::default()
    });
    desired.instance = Some(drasi_contracts::definition::InstanceSettings {
        feedback_shutdown: Some(true.into()),
        ..Default::default()
    });
    Ok(desired.normalized()?)
}

#[tokio::test]
async fn creation_receipt_preserves_assigned_uuid_after_deletion_and_reopen() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("creation.redb");
    let creation = creation(ComponentId::generate(), [1; 32]);
    let desired = component_definition(creation.components[0].id.clone())?;
    let replacement = component_definition(ComponentId::generate())?;
    let receipt = {
        let store = RedbConfigurationStore::new(&path, [18; 32])?;
        let session = store.open("instance").await?;
        let receipt = session
            .commit_desired(0, "create", &desired, Some(&creation))
            .await?;
        assert_eq!(receipt.creation.as_ref(), Some(&creation));
        assert_eq!(session.load().await?.desired, desired);
        session.snapshot("original").await?;
        let deletion = session
            .commit_desired(
                receipt.revision,
                "delete",
                &DesiredInstance::default(),
                None,
            )
            .await?;
        session
            .commit_desired(deletion.revision, "replacement", &replacement, None)
            .await?;
        session.close().await?;
        receipt
    };
    let store = RedbConfigurationStore::new(&path, [18; 32])?;
    let session = store.open("instance").await?;
    assert_eq!(session.receipt("create").await?, Some(receipt.clone()));
    assert_eq!(
        session
            .commit_desired(0, "create", &desired, Some(&creation))
            .await?,
        receipt
    );
    assert_eq!(session.load().await?.desired, replacement);
    assert_eq!(
        session.load_snapshot("original").await?.unwrap().desired,
        desired
    );
    for changed in [
        None,
        Some(AcceptedComponentCreation {
            components: vec![AcceptedComponentIdentity {
                id: ComponentId::generate(),
                name: ComponentName::try_new("orders")?,
            }],
            ..creation.clone()
        }),
        Some(AcceptedComponentCreation {
            allocations: vec![ComponentIdAllocation {
                requested: None,
                assigned: ComponentId::generate(),
            }],
            ..creation.clone()
        }),
        Some(AcceptedComponentCreation {
            request_digest: [2; 32],
            ..creation.clone()
        }),
    ] {
        let error = session
            .commit_desired(0, "create", &desired, changed.as_ref())
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ManagementError>(),
            Some(ManagementError::RequestConflict)
        ));
    }
    assert_eq!(session.load().await?.desired, replacement);
    session.close().await?;
    Ok(())
}

#[tokio::test]
async fn batch_receipt_preserves_all_assignments_after_removal_and_reopen() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("batch-creation.redb");
    let owner = ComponentId::generate();
    let second = ComponentId::generate();
    let helper = ComponentId::derive_owned(&owner, "timer")?;
    let mut desired = DesiredInstance::default();
    let mut components = Vec::new();
    for (id, name) in [
        (owner.clone(), "orders"),
        (second.clone(), "alerts"),
        (helper, "timer"),
    ] {
        let mut member = component_definition(id.clone())?;
        member.topology.components[0].name = ComponentName::try_new(name)?;
        desired
            .topology
            .components
            .extend(member.topology.components);
        components.push(AcceptedComponentIdentity {
            id,
            name: ComponentName::try_new(name)?,
        });
    }
    let desired = desired.normalized()?;
    let creation = AcceptedComponentCreation {
        components,
        allocations: vec![
            ComponentIdAllocation {
                requested: None,
                assigned: owner,
            },
            ComponentIdAllocation {
                requested: None,
                assigned: second,
            },
        ],
        request_digest: [3; 32],
    };
    let receipt = {
        let store = RedbConfigurationStore::new(&path, [20; 32])?;
        // A redb store provides `configurationPersistence`, and so by the
        // laws `stableComponentIds`, and requires `reconstructible`.
        assert_eq!(
            store.capabilities(),
            drasi_lib::graph::InstanceClaims::new().providing(drasi_lib::graph::Claim::component(
                drasi_lib::graph::Capability::ConfigurationPersistence
            ))
        );
        let claims = store.capabilities().with_laws();
        for capability in [
            drasi_lib::graph::Capability::ConfigurationPersistence,
            drasi_lib::graph::Capability::StableComponentIds,
        ] {
            assert!(claims.provides(capability, &drasi_lib::graph::Site::Component));
        }
        assert!(claims.requires(
            drasi_lib::graph::Capability::Reconstructible,
            &drasi_lib::graph::Site::Component
        ));
        let session = store.open("instance").await?;
        let receipt = session
            .commit_desired(0, "batch", &desired, Some(&creation))
            .await?;
        session
            .commit_desired(
                receipt.revision,
                "remove",
                &DesiredInstance::default(),
                None,
            )
            .await?;
        session.close().await?;
        receipt
    };
    let store = RedbConfigurationStore::new(&path, [20; 32])?;
    let session = store.open("instance").await?;
    assert_eq!(session.receipt("batch").await?, Some(receipt.clone()));
    assert_eq!(
        session
            .commit_desired(0, "batch", &desired, Some(&creation))
            .await?,
        receipt
    );
    assert!(session.load().await?.desired.topology.components.is_empty());
    assert_eq!(receipt.creation.as_ref().unwrap().components.len(), 3);
    assert_eq!(receipt.creation.as_ref().unwrap().allocations.len(), 2);
    session.close().await?;
    Ok(())
}

#[tokio::test]
async fn previous_configuration_formats_are_rejected_without_rewriting_records() -> Result<()> {
    for version in [1u32, 2, 3, 4, 5, 6, 7, 8] {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("old-format.redb");
        let (marker, current_bytes) = {
            let store = RedbConfigurationStore::new(&path, [19; 32])?;
            let session = store.open("instance").await?;
            session
                .commit_desired(0, "original", &DesiredInstance::default(), None)
                .await?;
            session.close().await?;
            let marker = seal(&store.owner, "drasi.configuration.key-check", &version)?;
            let transaction = store.owner.database.begin_write()?;
            transaction
                .open_table(METADATA)?
                .insert("key-check", marker.as_slice())?;
            transaction.commit()?;
            let transaction = store.owner.database.begin_read()?;
            let current_bytes = transaction
                .open_table(CURRENT)?
                .get("instance")?
                .unwrap()
                .value()
                .to_vec();
            (marker, current_bytes)
        };
        let error = RedbConfigurationStore::new(&path, [19; 32])
            .err()
            .expect("old identity format must reject");
        assert!(error.to_string().contains(&format!(
            "unsupported configuration database format {version}; this release reads formats 9 and 10"
        )));
        assert!(error.to_string().contains("use a fresh database"));
        let database = Database::create(&path)?;
        let transaction = database.begin_read()?;
        assert_eq!(
            transaction
                .open_table(METADATA)?
                .get("key-check")?
                .unwrap()
                .value(),
            marker
        );
        assert_eq!(
            transaction
                .open_table(CURRENT)?
                .get("instance")?
                .unwrap()
                .value(),
            current_bytes
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn initialization_preserves_accepted_empty_revision_zero_across_reopen() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("configuration.redb");
    let mut changed = DesiredInstance::default();
    changed.topology.requirements =
        drasi_lib::graph::PipeRequirements::new([drasi_lib::graph::PipeCapability::Backpressure]);
    {
        let store = RedbConfigurationStore::new(&path, [17; 32])?;
        assert!(store.configured_instance_ids().await?.is_empty());
        assert!(
            store
                .initialize_if_absent("first", "initial", &DesiredInstance::default())
                .await?
        );
        assert_eq!(store.configured_instance_ids().await?, ["first"]);
        assert!(
            !store
                .initialize_if_absent("first", "changed", &changed)
                .await?
        );
        let session = store.open("first").await?;
        assert_eq!(session.load().await?, CommittedConfiguration::default());
        assert!(session.receipt("initial").await?.unwrap().durable);
        assert!(session.receipt("changed").await?.is_none());
        assert!(store
            .initialize_if_absent("first", "racing", &changed)
            .await
            .unwrap_err()
            .downcast_ref::<ManagementError>()
            .is_some());
        session.close().await?;
        let external = store.open("external").await?;
        external
            .commit_desired(0, "accepted-elsewhere", &DesiredInstance::default(), None)
            .await?;
        external.close().await?;
    }
    let store = RedbConfigurationStore::new(&path, [17; 32])?;
    assert_eq!(
        store.configured_instance_ids().await?,
        ["external", "first"]
    );
    for instance in ["first", "external"] {
        assert!(
            !store
                .initialize_if_absent_with(instance, "obsolete", || {
                    anyhow::bail!("obsolete seed must not be evaluated")
                })
                .await?
        );
        assert!(
            !store
                .initialize_if_absent(instance, "changed", &changed)
                .await?
        );
        let session = store.open(instance).await?;
        assert_eq!(session.load().await?, CommittedConfiguration::default());
        session.close().await?;
    }
    assert!(
        store
            .initialize_if_absent("second", "initial", &changed)
            .await?
    );
    let session = store.open("second").await?;
    assert_eq!(session.load().await?.desired, changed);
    session.close().await?;
    let mut invalid = changed.clone();
    invalid.version = drasi_lib::management::DESIRED_INSTANCE_VERSION + 1;
    assert!(store
        .initialize_if_absent("third", "invalid", &invalid)
        .await
        .is_err());
    assert!(
        store
            .initialize_if_absent("third", "initial", &DesiredInstance::default())
            .await?
    );
    let session = store.open("third").await?;
    assert_eq!(session.load().await?, CommittedConfiguration::default());
    assert!(session.receipt("invalid").await?.is_none());
    session.close().await?;
    Ok(())
}

mod journal;
mod reliability;
mod update;

/// The incarnation of the configuration journal's change output is kept
/// beside the journal, per instance: the first kept wins, it survives a
/// reopen and a key rotation, and a database that lost it has none.
#[tokio::test(flavor = "current_thread")]
async fn the_journal_incarnation_is_kept_beside_the_journal() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("configuration.redb");
    {
        let store = RedbConfigurationStore::new(&path, [17; 32])?;
        let session = store.open("first").await?;
        assert_eq!(session.journal_incarnation().await?, None);
        assert_eq!(session.keep_journal_incarnation(7).await?, 7);
        assert_eq!(session.keep_journal_incarnation(9).await?, 7);
        session.close().await?;
        let other = store.open("second").await?;
        assert_eq!(other.journal_incarnation().await?, None);
        other.close().await?;
        store.rotate_key([18; 32]).await?;
    }
    let store = RedbConfigurationStore::new(&path, [18; 32])?;
    let session = store.open("first").await?;
    assert_eq!(session.journal_incarnation().await?, Some(7));
    session.close().await?;
    let lost = tempfile::tempdir()?;
    let store = RedbConfigurationStore::new(lost.path().join("configuration.redb"), [17; 32])?;
    let session = store.open("first").await?;
    assert_eq!(session.journal_incarnation().await?, None);
    session.close().await?;
    Ok(())
}
