// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use drasi_lib::{
    graph::{
        ComponentConstruction, ComponentDescriptor, ComponentId, ComponentRole,
        ComponentSpecification, ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan,
        ConfigurationValue, DesiredComponent, ImplementationIdentity,
    },
    management::ComponentUpdateDefinition,
    ComponentName,
};

fn update() -> Result<(DesiredInstance, DesiredInstance, AcceptedComponentUpdate)> {
    let id = ComponentId::generate();
    let specification = |query: &str| -> Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id.clone(), Vec::new())?,
            role: ComponentRole::ContinuousModel,
            completion: None,
            implementation: ImplementationIdentity::try_new("drasi.continuous-model/query", "1")?,
            configuration_version: 1,
            configuration: BTreeMap::from([(
                "query".into(),
                ConfigurationValue::Literal(query.into()),
            )]),
            dependencies: BTreeMap::new(),
        })
    };
    let desired = |specification: &ComponentSpecification| -> Result<DesiredInstance> {
        let mut desired = DesiredInstance::default();
        desired
            .topology
            .components
            .push(DesiredComponent::declaration(
                ComponentName::try_new("query")?,
                specification.clone(),
            ));
        Ok(desired.normalized()?)
    };
    let before = specification("MATCH (n) RETURN n")?;
    let after = specification("MATCH (n:Item) RETURN n")?;
    let target = desired(&after)?;
    assert!(matches!(
        &target.topology.components[0].construction,
        ComponentConstruction::Factory(stored) if stored == &after
    ));
    Ok((
        desired(&before)?,
        target,
        AcceptedComponentUpdate {
            component_id: id,
            operation_id: "accepted-update".into(),
            plan: ComponentUpdatePlan {
                mode: ComponentUpdateMode::Restart,
                data: ComponentUpdateData::Preserve,
            },
            current: ComponentUpdateDefinition::Component(before),
            proposed: ComponentUpdateDefinition::Component(after),
        },
    ))
}

#[tokio::test]
async fn accepted_updates_and_completion_survive_reopen_without_changing_receipts_or_snapshots(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("updates.redb");
    let (before, desired, update) = update()?;
    let receipt = {
        let store = RedbConfigurationStore::new(&path, [23; 32])?;
        let session = store.open("instance").await?;
        let initial = session.commit_desired(0, "initial", &before, None).await?;
        let change = test_change(
            initial.revision,
            &before,
            "update",
            &desired,
            std::slice::from_ref(&update),
        );
        let receipt = session
            .commit(initial.revision, "update", &desired, None, change.as_ref())
            .await?;
        assert_eq!(receipt.updates()?, vec![update.clone()]);
        assert_eq!(
            session.snapshot("pending").await?.pending_updates,
            vec![update.clone()]
        );
        session.close().await?;
        receipt
    };
    {
        let store = RedbConfigurationStore::new(&path, [23; 32])?;
        let session = store.open("instance").await?;
        assert_eq!(session.load().await?.pending_updates, vec![update.clone()]);
        let mut conflicting = update.clone();
        conflicting.operation_id = "different-operation".into();
        let replayed = test_change(1, &before, "update", &desired, &[conflicting.clone()]);
        assert!(matches!(
            session
                .commit(1, "update", &desired, None, replayed.as_ref())
                .await
                .unwrap_err()
                .downcast_ref(),
            Some(ManagementError::RequestConflict)
        ));
        let ComponentConstruction::Factory(target) = &desired.topology.components[0].construction
        else {
            unreachable!("a factory component");
        };
        let mut next = target.clone();
        next.configuration.insert(
            "query".into(),
            ConfigurationValue::Literal("MATCH (n:Other) RETURN n".into()),
        );
        let mut second = desired.clone();
        second.topology.components[0].construction = ComponentConstruction::Factory(next.clone());
        let mut again = conflicting.clone();
        again.current = ComponentUpdateDefinition::Component(target.clone());
        again.proposed = ComponentUpdateDefinition::Component(next);
        let refused = session
            .commit(
                receipt.revision,
                "second-update",
                &second,
                None,
                test_change(
                    receipt.revision,
                    &desired,
                    "second-update",
                    &second,
                    &[again],
                )
                .as_ref(),
            )
            .await
            .unwrap_err();
        assert!(
            format!("{refused:#}").contains(&format!(
                "component {} already has an incomplete accepted update (operation accepted-update)",
                update.component_id
            )),
            "{refused:#}"
        );
        let completion = ComponentUpdateCompletion {
            component_id: update.component_id.clone(),
            operation_id: update.operation_id.clone(),
        };
        let wrong = ComponentUpdateCompletion {
            operation_id: "wrong-operation".into(),
            ..completion.clone()
        };
        assert!(session
            .complete_updates(receipt.revision, &[completion.clone(), wrong])
            .await
            .is_err());
        assert_eq!(session.load().await?.pending_updates, vec![update.clone()]);
        assert!(session
            .complete_updates(0, std::slice::from_ref(&completion))
            .await
            .is_err());
        let completed = session
            .complete_updates(receipt.revision, std::slice::from_ref(&completion))
            .await?;
        assert_eq!(completed.desired, desired);
        assert_eq!(completed.revision, receipt.revision);
        assert!(completed.pending_updates.is_empty());
        assert_eq!(
            session
                .complete_updates(receipt.revision, &[completion])
                .await?,
            completed
        );
        assert_eq!(session.receipt("update").await?, Some(receipt.clone()));
        assert_eq!(
            session
                .load_snapshot("pending")
                .await?
                .unwrap()
                .pending_updates,
            vec![update.clone()]
        );
        session.close().await?;
    }
    let store = RedbConfigurationStore::new(&path, [23; 32])?;
    let session = store.open("instance").await?;
    assert!(session.load().await?.pending_updates.is_empty());
    assert_eq!(
        session
            .commit(1, "update", &desired, None, receipt.change.as_ref())
            .await?,
        receipt
    );
    assert!(session.load().await?.pending_updates.is_empty());
    session.close().await?;
    Ok(())
}

#[tokio::test]
async fn expiring_receipts_does_not_expire_an_unfinished_update() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = RedbConfigurationStore::new_with_options(
        directory.path().join("expiring.redb"),
        [24; 32],
        ConfigurationStoreOptions {
            receipt_batch_capacity: std::num::NonZeroUsize::new(1),
        },
    )?;
    let session = store.open("instance").await?;
    let (before, desired, update) = update()?;
    let initial = session.new_request_id().await?;
    let initial = session.commit_desired(0, &initial, &before, None).await?;
    let request = session.new_request_id().await?;
    let change = test_change(
        initial.revision,
        &before,
        &request,
        &desired,
        std::slice::from_ref(&update),
    );
    let receipt = session
        .commit(initial.revision, &request, &desired, None, change.as_ref())
        .await?;
    let _next = session.new_request_id().await?;
    assert!(matches!(
        session
            .receipt(&request)
            .await
            .unwrap_err()
            .downcast_ref::<ManagementError>(),
        Some(ManagementError::RequestExpired)
    ));
    assert_eq!(session.load().await?.pending_updates, vec![update.clone()]);
    let completed = session
        .complete_updates(
            receipt.revision,
            &[ComponentUpdateCompletion {
                component_id: update.component_id,
                operation_id: update.operation_id,
            }],
        )
        .await?;
    assert!(completed.pending_updates.is_empty());
    session.close().await?;
    Ok(())
}
