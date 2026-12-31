// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The journal table: one immutable entry per accepted change, written in
//! the transaction that stores the state and the receipt.

use super::super::*;
use drasi_contracts::configuration_change::ChangeDirective;
use drasi_lib::graph::{
    ComponentDescriptor, ComponentId, ComponentName, ComponentRole, ComponentSpecification,
    DesiredComponent, ImplementationIdentity, PipeCapability, PipeRequirements,
};

fn instance(components: &[(&ComponentId, &str)], backpressure: bool) -> DesiredInstance {
    let mut desired = DesiredInstance::default();
    for (id, name) in components {
        let specification = ComponentSpecification {
            descriptor: ComponentDescriptor::try_new((*id).clone(), Vec::new()).unwrap(),
            role: ComponentRole::Service,
            completion: None,
            implementation: ImplementationIdentity::try_new("test-redb.service/journal", "1")
                .unwrap(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        };
        desired
            .topology
            .components
            .push(DesiredComponent::declaration(
                ComponentName::try_new(*name).unwrap(),
                specification,
            ));
    }
    if backpressure {
        desired.topology.requirements = PipeRequirements::new([PipeCapability::Backpressure]);
    }
    desired.normalized().unwrap()
}

fn replayed(changes: &[ConfigurationChange]) -> DesiredInstance {
    changes
        .iter()
        .fold(DesiredInstance::default(), |state, change| {
            drasi_lib::management::apply_change(&state, &change.operations).unwrap()
        })
}

#[tokio::test]
async fn the_entry_and_the_state_commit_together_or_not_at_all() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("journal.redb");
    let (first, second) = (ComponentId::generate(), ComponentId::generate());
    let seeded = instance(&[(&first, "first")], false);
    let grown = instance(&[(&first, "first"), (&second, "second")], false);
    {
        let store = RedbConfigurationStore::new(&path, [31; 32])?;
        let session = store.open("instance").await?;
        session.commit_desired(0, "seed", &seeded, None).await?;
        store
            .owner
            .fail_before_journal
            .store(true, Ordering::Release);
        let error = session
            .commit_desired(1, "grow", &grown, None)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("injected failure between the configuration and its journal entry"),
            "{error:#}"
        );
        session.close().await?;
    }
    let store = RedbConfigurationStore::new(&path, [31; 32])?;
    let session = store.open("instance").await?;
    let committed = session.load().await?;
    assert_eq!((committed.revision, &committed.desired), (1, &seeded));
    assert_eq!(session.receipt("grow").await?, None);
    let changes = session.configuration_changes(0).await?;
    assert_eq!(changes.len(), 1);
    assert_eq!(replayed(&changes), seeded);

    let receipt = session.commit_desired(1, "grow", &grown, None).await?;
    assert_eq!(receipt.revision, 2);
    let changes = session.configuration_changes(0).await?;
    assert_eq!(changes.len(), 2);
    assert_eq!(receipt.change.as_ref(), changes.last());
    assert_eq!(replayed(&changes), session.load().await?.desired);
    session.close().await?;
    Ok(())
}

#[tokio::test]
async fn the_journal_survives_reopen_and_key_rotation_and_replays_to_the_stored_state() -> Result<()>
{
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("journal.redb");
    let (first, second) = (ComponentId::generate(), ComponentId::generate());
    let states = [
        instance(&[(&first, "first")], false),
        instance(&[(&first, "first"), (&second, "second")], true),
        instance(&[(&first, "renamed"), (&second, "second")], true),
        instance(&[(&second, "second")], false),
    ];
    let (seed, last) = {
        let store = RedbConfigurationStore::new(&path, [32; 32])?;
        let session = store.open("instance").await?;
        let mut receipts = Vec::new();
        for (index, state) in states.iter().enumerate() {
            let revision = session.load().await?.revision;
            receipts.push(
                session
                    .commit_desired(revision, &format!("request-{index}"), state, None)
                    .await?,
            );
        }
        let identical = session
            .commit_desired(4, "identical", &states[3], None)
            .await?;
        assert_eq!((identical.revision, identical.change), (4, None));
        let current = session.load().await?;
        let directive = drasi_lib::management::configuration_change(
            &current,
            &current.desired,
            "retire",
            &[],
            vec![ChangeDirective::Retire],
        )
        .unwrap();
        let directed = session
            .commit(4, "retire", &current.desired, None, directive.as_ref())
            .await?;
        assert_eq!(directed.revision, 5);
        let conflict = session
            .commit_desired(4, "stale", &states[0], None)
            .await
            .unwrap_err();
        assert!(matches!(
            conflict.downcast_ref(),
            Some(ManagementError::RevisionConflict {
                expected: 4,
                actual: 5
            })
        ));
        session.close().await?;
        (receipts.swap_remove(0), directed)
    };
    let store = RedbConfigurationStore::new(&path, [32; 32])?;
    store.rotate_key([33; 32]).await?;
    drop(store);
    let store = RedbConfigurationStore::new(&path, [33; 32])?;
    let session = store.open("instance").await?;
    let changes = session.configuration_changes(0).await?;
    assert_eq!(
        changes
            .iter()
            .map(|change| (change.revision, change.request_id.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, "request-0"),
            (2, "request-1"),
            (3, "request-2"),
            (4, "request-3"),
            (5, "retire")
        ]
    );
    assert_eq!(replayed(&changes), session.load().await?.desired);
    assert_eq!(session.configuration_changes(3).await?, changes[3..]);
    assert!(session.configuration_changes(5).await?.is_empty());
    assert!(session.configuration_changes(u64::MAX).await?.is_empty());

    // A replayed request returns the original receipt and change.
    assert_eq!(
        session
            .commit_desired(0, "request-0", &states[0], None)
            .await?,
        seed
    );
    assert_eq!(seed.change.as_ref(), changes.first());
    assert_eq!(session.receipt("retire").await?, Some(last));

    // The stored state keeps no list of accepted updates of its own.
    let transaction = store.owner.database.begin_read()?;
    let record: serde_json::Value = unseal(
        &store.owner,
        "current:instance",
        transaction
            .open_table(CURRENT)?
            .get("instance")?
            .unwrap()
            .value(),
    )?;
    let fields: Vec<_> = record.as_object().unwrap().keys().cloned().collect();
    assert_eq!(fields, ["desired", "open", "revision"]);
    drop(transaction);
    session.close().await?;
    Ok(())
}
