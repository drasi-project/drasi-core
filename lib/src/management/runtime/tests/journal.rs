// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Requests reach the journal through the configuration owner.

use drasi_contracts::configuration_change::ChangeDirective;

use super::super::*;

/// A request that changes nothing and carries no directive keeps its
/// revision and is not journaled; a directive that cannot apply is refused
/// before anything is committed. A directive without a difference is a
/// change (`lib/tests/management/apply_definition.rs`).
#[tokio::test]
async fn an_identical_request_is_not_journaled_and_a_directive_that_cannot_apply_is_refused() {
    let core = crate::DrasiLib::builder().build().await.unwrap();
    let management = core.management().unwrap();
    let current = core.configuration().unwrap();

    let identical = crate::test_fixtures::apply_desired(
        management,
        current.revision,
        "identical".into(),
        current.desired.clone(),
    )
    .await
    .unwrap();
    assert_eq!(identical.revision, current.revision);
    assert!(identical.change.is_none());
    assert!(core
        .configuration_changes(current.revision)
        .await
        .unwrap()
        .is_empty());

    // Nothing is removed, so there is no recovery domain to retire.
    let error = management
        .apply_directed(
            current.revision,
            "retire".into(),
            current.desired.clone(),
            vec![ChangeDirective::Retire],
            Default::default(),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("`retire`: the request retires no recovery domain"),
        "{error:#}"
    );
    let unknown = ComponentId::generate();
    let error = management
        .apply_directed(
            current.revision,
            "restart".into(),
            current.desired.clone(),
            vec![ChangeDirective::Restart(vec![unknown.clone()])],
            Default::default(),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains(&format!(
            "`restart` names component {unknown}, which the configuration does not have"
        )),
        "{error:#}"
    );
    assert_eq!(core.configuration().unwrap().revision, current.revision);
    assert!(core.configuration_changes(0).await.unwrap().is_empty());
    core.shutdown().await.result.unwrap();
}
