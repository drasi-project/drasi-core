// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Requests reach the journal through the configuration owner.

use drasi_contracts::configuration_change::ChangeDirective;

use super::super::*;

#[tokio::test]
async fn a_directive_without_a_difference_is_journaled_and_an_identical_request_is_not() {
    let core = crate::DrasiLib::builder().build().await.unwrap();
    let management = core.management().unwrap();
    let current = core.desired_configuration().unwrap();

    let identical = core
        .apply_desired_state(current.revision, "identical", current.desired.clone())
        .await
        .unwrap();
    assert_eq!(identical.revision, current.revision);
    assert!(identical.change.is_none());
    assert!(core
        .configuration_changes(current.revision)
        .await
        .unwrap()
        .is_empty());

    let directed = management
        .apply_directed(
            current.revision,
            "retire".into(),
            current.desired.clone(),
            vec![ChangeDirective::Retire],
        )
        .await
        .unwrap();
    assert_eq!(directed.revision, current.revision + 1);
    let change = directed.change.clone().unwrap();
    assert!(change.operations.is_empty());
    assert_eq!(change.directives, vec![ChangeDirective::Retire]);
    assert_eq!(
        (change.from_revision, change.request_id.as_str()),
        (current.revision, "retire")
    );
    assert_eq!(
        core.configuration_changes(current.revision).await.unwrap(),
        vec![change]
    );
    assert_eq!(
        management
            .apply_directed(
                current.revision,
                "retire".into(),
                current.desired.clone(),
                vec![ChangeDirective::Retire],
            )
            .await
            .unwrap(),
        directed,
        "a replay returns the original receipt and change"
    );

    let unknown = ComponentId::generate();
    let error = management
        .apply_directed(
            directed.revision,
            "restart".into(),
            current.desired.clone(),
            vec![ChangeDirective::Restart(vec![unknown.clone()])],
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains(&format!(
            "`restart` names component {unknown}, which the configuration does not have"
        )),
        "{error:#}"
    );
    let error = core
        .apply_desired_state(current.revision, "stale", current.desired)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<ManagementError>(),
            Some(ManagementError::RevisionConflict { expected, actual })
                if *expected == current.revision && *actual == directed.revision
        ),
        "{error:#}"
    );
    assert_eq!(
        core.configuration_changes(0).await.unwrap().len() as u64,
        directed.revision
    );
    core.shutdown().await.unwrap();
}
