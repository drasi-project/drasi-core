// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The way out of an object that the program supplied, for a request that is refused and
//! for one that only looks (rule 9 of `lib/spec/rules/drasilib-as-a-unit.md`).

use std::sync::atomic::AtomicUsize;

use super::super::*;
use crate::application::supplied::SuppliedObject;
use crate::builder::Beside;
use crate::definition::{GraphDefinition, GraphDefinitionExt, RoleSection};
use crate::graph::LifecycleState;
use crate::management::request::Action;
use crate::management::{ChangeRequest, Preview};
use crate::status::{Fix, Problem};
use crate::test_fixtures::scripted::Supplied;
use crate::{DrasiError, DrasiLib};

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

/// A request that waits for an answer from before another one, the first fault: the object
/// was kept for good.
#[tokio::test]
async fn u7_a_refusal_for_a_wrong_revision_releases_its_object() {
    let core = DrasiLib::builder().build().await.unwrap();
    let before = core.configuration().unwrap().revision;
    let (email, dropped, hooks) = Supplied::entry();
    let refused = core.add_reaction("email", email).expected_revision(7).await;
    assert!(matches!(
        refused,
        Err(DrasiError::RevisionConflict { expected: 7, .. })
    ));
    assert_eq!((count(&dropped), count(&hooks)), (1, 0));
    assert_eq!(core.configuration().unwrap().revision, before);
    core.shutdown().await.result.unwrap();
}

/// The second fault: a refusal ended the objects of every request. `email` waits for its
/// store, so the graph has not taken its object yet when the next request is refused.
#[tokio::test]
async fn u7_a_refusal_keeps_the_object_of_an_earlier_request() {
    let core = DrasiLib::builder().build().await.unwrap();
    core.start().await.unwrap();
    let (email, dropped, hooks) = Supplied::entry();
    let added = core.add_reaction("email", email.state_store("disk")).await;
    core.settled(added.unwrap().revision).await.unwrap();
    let (invoice, other, _) = Supplied::entry();
    let refused = core.add_reaction("invoice", invoice).expected_revision(99);
    refused.await.unwrap_err();
    assert_eq!((count(&dropped), count(&other)), (0, 1));
    assert_eq!(count(&hooks), 0);

    let disk = "version: 1\nstateStores: { disk: { kind: drasi.state-store/memory } }";
    let disk = GraphDefinition::from_yaml(disk).unwrap();
    let came = core.apply(crate::management::Request::merge(disk)).await;
    core.settled(came.unwrap().revision).await.unwrap();
    let email = core.component("email").await.unwrap();
    assert_eq!(email.state, LifecycleState::Running);
    assert_eq!((count(&dropped), count(&hooks)), (0, 1));
    core.shutdown().await.result.unwrap();
    assert_eq!((count(&dropped), count(&hooks)), (1, 2));
}

/// Rules 45 and P6: the object goes before its store, and the graph has no other one. No
/// request of a host takes a store away from a component that stays, so an edit does it.
#[tokio::test]
async fn u7_an_object_whose_store_leaves_has_failed_for_good() {
    let folder = tempfile::tempdir().unwrap();
    let disk = crate::test_fixtures::rocks_provider(folder.path());
    let text = "version: 1\nstateStores: { disk: { kind: drasi.state-store/application } }";
    let core = DrasiLib::builder()
        .with_state_store("disk", disk)
        .with_definition_yaml(text);
    let core = core.build().await.unwrap();
    core.start().await.unwrap();
    let (email, dropped, hooks) = Supplied::entry();
    let added = core.add_reaction("email", email.state_store("disk")).await;
    core.settled(added.unwrap().revision).await.unwrap();
    let email = core.component("email").await.unwrap();
    assert_eq!(email.needs_fixing, []);
    assert_eq!((email.state, count(&hooks)), (LifecycleState::Running, 1));

    let management = core.management().unwrap();
    let without_the_store = AuthoringOperation::Edit {
        generations: BTreeMap::new(),
        edit: Box::new(|desired| {
            desired.providers.clear();
            desired.topology.resources.clear();
            desired.topology.resource_configurations.clear();
            Ok(())
        }),
        replay: None,
    };
    let left = management.accept_auto(without_the_store).await.unwrap();
    core.settled(left.revision).await.unwrap();
    let email = core.component("email").await.unwrap();
    assert_eq!(email.state, LifecycleState::CreationFailed);
    // One `initialize` and one `dispose`, and no build after it.
    assert_eq!((count(&hooks), count(&dropped)), (2, 1));
    let causes = core.needs_fixing().await.unwrap();
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].fix, Fix::AddAgain);
    assert!(
        matches!(&causes[0].problem, Problem::CreationFailed { cause }
            if cause.contains("the object that the program supplied is gone")),
        "{causes:?}"
    );
    core.shutdown().await.result.unwrap();
}

/// No request of the public API previews an object, and the driver answers one all the same.
#[tokio::test]
async fn u7_a_preview_uses_no_object() {
    let core = DrasiLib::builder().build().await.unwrap();
    let before = core.configuration().unwrap().revision;
    let (email, dropped, hooks) = Supplied::entry();
    let (entry, component, object) = email.into_parts();
    let object = SuppliedObject::new(component, object).unwrap();
    let action = Action::Add {
        section: RoleSection::Reactions,
        name: "email".into(),
        entry: entry.into_component_entry(),
        beside: Some(Beside::Object(object)),
    };
    let preview = ChangeRequest::<Preview>::new(&core, action).await.unwrap();
    assert_eq!(preview.change.operations.len(), 1);
    assert_eq!((count(&dropped), count(&hooks)), (1, 0));
    assert_eq!(core.configuration().unwrap().revision, before);
    assert!(core.component("email").await.is_err());
    core.shutdown().await.result.unwrap();
}

/// Rule 12: the preview of an all-or-nothing request opens nothing, and its object goes unused.
#[tokio::test]
async fn u6_a_preview_with_an_object_opens_nothing() {
    let core = DrasiLib::builder().build().await.unwrap();
    let before = core.configuration().unwrap().revision;
    let (email, dropped, hooks) = Supplied::entry();
    let (entry, component, object) = email.into_parts();
    let action = Action::Add {
        section: RoleSection::Reactions,
        name: "email".into(),
        entry: entry.into_component_entry(),
        beside: Some(Beside::Object(
            SuppliedObject::new(component, object).unwrap(),
        )),
    };
    let preview = ChangeRequest::<Preview>::new(&core, action);
    let preview = preview.all_or_nothing_default().await.unwrap();
    assert_eq!(preview.change.mode, ChangeMode::AllOrNothing);
    assert_eq!(preview.change.operations.len(), 1);
    assert_eq!((count(&dropped), count(&hooks)), (1, 0));
    let after = core.configuration().unwrap();
    assert_eq!((after.revision, after.open_change()), (before, None));
    assert!(core.component("email").await.is_err());
    core.shutdown().await.result.unwrap();
}
