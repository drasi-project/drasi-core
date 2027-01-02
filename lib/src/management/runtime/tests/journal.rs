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

    let unknown = ComponentId::generate();
    let error = management
        .apply_directed(
            current.revision,
            "restart".into(),
            current.desired.clone(),
            vec![ChangeDirective::Restart(vec![unknown.clone()])],
            BTreeSet::new(),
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

/// The program supplied the object of the component, and only the program can make another
/// one. So both words are refused at their place, before anything is stored.
#[tokio::test]
async fn a_word_for_a_component_whose_object_the_program_supplied_is_refused() {
    use crate::test_fixtures::scripted;
    use crate::{definition::GraphDefinition, management::Request};

    let core = crate::DrasiLib::builder().build().await.unwrap();
    let nothing = || Request::merge(GraphDefinition::new());
    let (email, _, _) = scripted::Supplied::entry();
    core.add_reaction("email", email).await.unwrap();
    let before = core.configuration().unwrap().revision;
    for (request, place) in [
        (core.apply(nothing()).replace("email"), "replace[0]"),
        (core.apply(nothing()).begin_again("email"), "begin_again[0]"),
    ] {
        let error = format!("{:?}", request.await.unwrap_err());
        assert!(error.contains(place), "{error}");
        assert!(
            error.contains("component `email`: the program supplied its object"),
            "{error}"
        );
    }
    assert_eq!(core.configuration().unwrap().revision, before);
    core.shutdown().await.result.unwrap();
}
