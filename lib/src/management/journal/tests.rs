// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, num::NonZeroUsize};

use drasi_contracts::{configuration_change::ConfigurationOperation, contract::Loss};

use super::*;
use crate::graph::{
    ComponentDescriptor, ComponentId, ComponentName, ComponentRole, ComponentSpecification,
    ConfigurationValue, DesiredComponent, ImplementationIdentity,
};
use crate::management::{memory::MemoryConfigStore, ConfigurationStore, InitialConfiguration};

fn specification(id: &ComponentId, query: &str) -> ComponentSpecification {
    ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(id.clone(), Vec::new()).unwrap(),
        role: ComponentRole::ContinuousModel,
        completion: None,
        implementation: ImplementationIdentity::try_new("test-lib.continuous-model/journal", "1")
            .unwrap(),
        configuration_version: 1,
        configuration: BTreeMap::from([(
            "query".into(),
            ConfigurationValue::Literal(query.into()),
        )]),
        dependencies: BTreeMap::new(),
    }
}

/// An instance with one component per `(id, query)`.
fn instance(components: &[(&ComponentId, &str)]) -> DesiredInstance {
    let mut desired = DesiredInstance::default();
    for (index, (id, query)) in components.iter().enumerate() {
        desired
            .topology
            .components
            .push(DesiredComponent::declaration(
                ComponentName::try_new(format!("component-{index}")).unwrap(),
                specification(id, query),
            ));
    }
    desired.normalized().unwrap()
}

/// A change of the graph itself, and of no component: the isolation group `edge`.
fn edge_group() -> BTreeMap<String, crate::definition::IsolationGroup> {
    BTreeMap::from([(
        "edge".to_owned(),
        crate::definition::IsolationGroup::default(),
    )])
}

/// The accepted update of component `id` from `before` to `after`.
fn update(id: &ComponentId, operation: &str, before: &str, after: &str) -> AcceptedComponentUpdate {
    AcceptedComponentUpdate {
        component_id: id.clone(),
        operation_id: operation.into(),
        plan: UpdatePlan::new(Loss::Object, false),
        current: ComponentUpdateDefinition::Component(specification(id, before)),
        proposed: ComponentUpdateDefinition::Component(specification(id, after)),
    }
}

/// Commits `desired` to `stored` as request `request`, with its change.
fn commit(
    stored: &mut StoredConfiguration,
    request: &str,
    desired: &DesiredInstance,
    updates: &[AcceptedComponentUpdate],
) -> AcceptanceReceipt {
    let current = stored.load().unwrap();
    let change = configuration_change(&current, desired, request, updates, Vec::new()).unwrap();
    stored
        .commit(current.revision, request, desired, None, change.as_ref())
        .unwrap()
}

/// Folding every change of the journal over an empty configuration gives
/// the stored state.
fn replayed(changes: &[ConfigurationChange]) -> DesiredInstance {
    changes
        .iter()
        .fold(DesiredInstance::default(), |state, change| {
            crate::management::apply_change(&state, &change.operations).unwrap()
        })
}

#[test]
fn the_first_change_of_a_seed_is_all_additions_and_its_diff_from_empty() {
    let id = ComponentId::generate();
    let seeded = instance(&[(&id, "MATCH (n) RETURN n")]);
    let initial = InitialConfiguration::new("seed", seeded.clone(), None).unwrap();
    let change = initial.change.unwrap();
    assert_eq!((change.from_revision, change.revision), (0, 1));
    assert_eq!(change.request_id, "seed");
    assert!(change
        .operations
        .iter()
        .all(|operation| matches!(operation, ConfigurationOperation::Added { .. })));
    assert_eq!(
        change.operations,
        crate::management::diff(&DesiredInstance::default(), &seeded).unwrap()
    );
    assert!(
        InitialConfiguration::new("empty", DesiredInstance::default(), None)
            .unwrap()
            .change
            .is_none(),
        "an empty seed changes nothing"
    );
}

#[test]
fn the_journal_replays_to_the_stored_state_and_a_replay_returns_the_original_change() {
    let (first, second) = (ComponentId::generate(), ComponentId::generate());
    let mut stored = StoredConfiguration::new(None, true);
    let seeded = instance(&[(&first, "MATCH (n) RETURN n")]);
    let seed = commit(&mut stored, "seed", &seeded, &[]);
    let mut grown = instance(&[(&first, "MATCH (n) RETURN n"), (&second, "MATCH (m) RETURN m")]);
    grown.isolation = edge_group();
    let grown = grown.normalized().unwrap();
    commit(&mut stored, "grow", &grown, &[]);
    let mut updated =
        instance(&[(&first, "MATCH (n:Item) RETURN n"), (&second, "MATCH (m) RETURN m")]);
    updated.isolation = edge_group();
    let updated = updated.normalized().unwrap();
    let accepted = update(
        &first,
        "update-first",
        "MATCH (n) RETURN n",
        "MATCH (n:Item) RETURN n",
    );
    let receipt = commit(
        &mut stored,
        "update",
        &updated,
        std::slice::from_ref(&accepted),
    );
    assert_eq!(receipt.updates().unwrap(), vec![accepted.clone()]);
    let shrunk = instance(&[(&second, "MATCH (m) RETURN m")]);
    commit(&mut stored, "shrink", &shrunk, &[]);

    let changes = stored.configuration_changes(0).unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|change| (change.revision, change.request_id.as_str()))
            .collect::<Vec<_>>(),
        [(1, "seed"), (2, "grow"), (3, "update"), (4, "shrink")]
    );
    assert_eq!(replayed(&changes), stored.load().unwrap().desired);
    assert_eq!(stored.configuration_changes(2).unwrap(), changes[2..]);
    assert!(stored.configuration_changes(4).unwrap().is_empty());

    // A replay returns the original receipt and change, even at an old
    // revision; a different change under the same ID is a conflict.
    assert_eq!(
        stored
            .commit(0, "seed", &seeded, None, seed.change.as_ref())
            .unwrap(),
        seed
    );
    let other = configuration_change(
        &CommittedConfiguration::default(),
        &seeded,
        "seed",
        &[],
        vec![ChangeDirective::Replace(vec![first.clone()])],
    )
    .unwrap();
    let conflict = stored
        .commit(0, "seed", &seeded, None, other.as_ref())
        .unwrap_err();
    assert!(matches!(
        conflict.downcast_ref(),
        Some(ManagementError::RequestConflict)
    ));
}

#[test]
fn a_revision_conflict_and_an_unmatched_change_are_refused() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    let seeded = instance(&[(&id, "MATCH (n) RETURN n")]);
    commit(&mut stored, "seed", &seeded, &[]);
    let changed = instance(&[(&id, "MATCH (n:Item) RETURN n")]);
    let stale = configuration_change(
        &CommittedConfiguration::default(),
        &changed,
        "stale",
        &[],
        Vec::new(),
    )
    .unwrap();
    let error = stored
        .commit(0, "stale", &changed, None, stale.as_ref())
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(ManagementError::RevisionConflict {
            expected: 0,
            actual: 1
        })
    ));
    let error = stored.commit(1, "bare", &changed, None, None).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("changes the desired configuration and carries no configuration change"),
        "{error}"
    );
    let error = stored
        .commit(1, "mismatched", &changed, None, stale.as_ref())
        .unwrap_err();
    assert!(
        error.to_string().contains(
            "the configuration change is from revision 0 to 1, and the store is at revision 1"
        ),
        "{error}"
    );
    assert_eq!(stored.load().unwrap().revision, 1);
    assert_eq!(stored.configuration_changes(0).unwrap().len(), 1);
}

#[test]
fn an_identical_request_keeps_its_revision_and_a_directive_makes_a_change() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    let seeded = instance(&[(&id, "MATCH (n) RETURN n")]);
    commit(&mut stored, "seed", &seeded, &[]);
    let identical = commit(&mut stored, "identical", &seeded, &[]);
    assert_eq!((identical.revision, identical.change), (1, None));
    let current = stored.load().unwrap();
    let directed = configuration_change(
        &current,
        &seeded,
        "restart",
        &[],
        vec![ChangeDirective::Restart(vec![id.clone()])],
    )
    .unwrap()
    .unwrap();
    assert!(directed.operations.is_empty());
    let receipt = stored
        .commit(1, "restart", &seeded, None, Some(&directed))
        .unwrap();
    assert_eq!(receipt.revision, 2);
    assert_eq!(stored.configuration_changes(1).unwrap(), vec![directed]);

    let unknown = ComponentId::generate();
    let error = configuration_change(
        &stored.load().unwrap(),
        &seeded,
        "refused",
        &[],
        vec![ChangeDirective::Replace(vec![unknown.clone()])],
    )
    .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains(&format!(
            "`replace` names component {unknown}, which the configuration does not have"
        )),
        "{message}"
    );
}

/// The commit of a later change of the component closes its incomplete update, with a plan
/// or without one, and so does its removal. A refused commit, a new name and a change of
/// another component close nothing, and the entry that accepted the update stays as it was.
#[test]
fn a_later_change_closes_the_incomplete_update_of_the_component() {
    let [id, other] = [(); 2].map(|()| ComponentId::generate());
    let mut stored = StoredConfiguration::new(None, true);
    commit(
        &mut stored,
        "seed",
        &instance(&[(&id, OLD), (&other, OLD)]),
        &[],
    );
    let updated = instance(&[(&id, NEW), (&other, OLD)]);
    let first = update(&id, "first", OLD, NEW);
    commit(&mut stored, "first", &updated, std::slice::from_ref(&first));
    let journaled = stored.configuration_changes(0).unwrap();

    let mut renamed = updated.clone();
    let mut components = renamed.topology.components.iter_mut();
    let component = components.find(|it| it.descriptor.id() == &id).unwrap();
    component.name = ComponentName::try_new("renamed").unwrap();
    let beside = instance(&[(&id, NEW), (&other, NEW)]);
    for (request, desired) in [("rename", &renamed), ("beside", &beside)] {
        let mut stored = stored.clone();
        commit(&mut stored, request, desired, &[]);
        assert_eq!(
            stored.load().unwrap().pending_updates,
            std::slice::from_ref(&first)
        );
    }

    let latest = "MATCH (n:Other) RETURN n";
    let again = instance(&[(&id, latest), (&other, OLD)]);
    let second = update(&id, "second", NEW, latest);
    for (updates, left) in [(vec![second.clone()], vec![second]), (vec![], vec![])] {
        let mut stored = stored.clone();
        let current = stored.load().unwrap();
        let change = configuration_change(&current, &again, "again", &updates, vec![]);
        let change = change.unwrap();
        let before = stored.clone();
        assert!(stored
            .commit(1, "again", &again, None, change.as_ref())
            .is_err());
        assert_eq!(stored, before);
        stored
            .commit(2, "again", &again, None, change.as_ref())
            .unwrap();
        assert_eq!(stored.load().unwrap().pending_updates, left);
        assert_eq!(stored.configuration_changes(0).unwrap()[..2], journaled);
    }
    commit(&mut stored, "removal", &instance(&[(&other, OLD)]), &[]);
    assert_eq!(stored.load().unwrap().pending_updates, []);
}

/// `restart` is not in the stored plan: the entry has it as its directive. A new object is
/// started anyway.
#[test]
fn the_plan_of_an_update_follows_from_its_entry() {
    let id = ComponentId::generate();
    for (loses, directives, restarts) in [
        (Loss::None, vec![], false),
        (
            Loss::None,
            vec![ChangeDirective::Restart(vec![id.clone()])],
            true,
        ),
        (
            Loss::Data,
            vec![ChangeDirective::Restart(vec![id.clone()])],
            false,
        ),
    ] {
        let mut stored = StoredConfiguration::new(None, true);
        commit(&mut stored, "seed", &instance(&[(&id, OLD)]), &[]);
        let planned = AcceptedComponentUpdate {
            plan: UpdatePlan { loses, restarts },
            ..update(&id, "update", OLD, NEW)
        };
        let desired = instance(&[(&id, NEW)]);
        let updates = std::slice::from_ref(&planned);
        let current = stored.load().unwrap();
        let change = configuration_change(&current, &desired, "update", updates, directives);
        stored
            .commit(1, "update", &desired, None, change.unwrap().as_ref())
            .unwrap();
        assert_eq!(stored.load().unwrap().pending_updates, [planned]);
    }
}

/// A journal entry whose plan has the older form does not open: the error names the entry
/// and says that its form is older.
#[test]
fn a_stored_plan_of_the_older_form_does_not_open() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    commit(&mut stored, "seed", &instance(&[(&id, OLD)]), &[]);
    let updated = instance(&[(&id, NEW)]);
    commit(
        &mut stored,
        "update",
        &updated,
        &[update(&id, "update", OLD, NEW)],
    );
    let mut wire = serde_json::to_value(&stored).unwrap();
    assert_eq!(
        serde_json::from_value::<StoredConfiguration>(wire.clone()).unwrap(),
        stored
    );
    let operations = wire["entries"][1]["operations"].as_array_mut().unwrap();
    let mut plans = operations.iter_mut().filter(|it| it["plan"].is_object());
    plans.next().unwrap()["plan"] =
        serde_json::json!({"operationId": "update", "mode": "inPlace", "data": "preserve"});
    let text = serde_json::to_string(&wire).unwrap();
    let error = serde_json::from_str::<StoredConfiguration>(&text).unwrap_err();
    let error = error.to_string();
    assert!(
        error.contains("journal entry of revision 2") && error.contains("older form"),
        "{error}"
    );
}

#[test]
fn incomplete_updates_come_from_the_journal_and_hold_retention() {
    let id = ComponentId::generate();
    let bound = NonZeroUsize::new(1).unwrap();
    let mut stored = StoredConfiguration::new(Some(bound), true);
    let seeded = instance(&[(&id, "MATCH (n) RETURN n")]);
    commit(&mut stored, "seed", &seeded, &[]);
    let updated = instance(&[(&id, "MATCH (n:Item) RETURN n")]);
    let accepted = update(
        &id,
        "update",
        "MATCH (n) RETURN n",
        "MATCH (n:Item) RETURN n",
    );
    commit(
        &mut stored,
        "update",
        &updated,
        std::slice::from_ref(&accepted),
    );
    assert_eq!(
        stored.load().unwrap().pending_updates,
        vec![accepted.clone()]
    );

    // A second update of the component closes the first, which is incomplete.
    let again = instance(&[(&id, "MATCH (n:Other) RETURN n")]);
    let second = update(
        &id,
        "again",
        "MATCH (n:Item) RETURN n",
        "MATCH (n:Other) RETURN n",
    );
    let change = configuration_change(
        &stored.load().unwrap(),
        &again,
        "again",
        std::slice::from_ref(&second),
        Vec::new(),
    )
    .unwrap();
    let mut later = stored.clone();
    later
        .commit(2, "again", &again, None, change.as_ref())
        .unwrap();
    assert_eq!(later.load().unwrap().pending_updates, [second]);
    // The entry of the first has no work left, so the bound drops it.
    assert_eq!(later.configuration_changes(2).unwrap().len(), 1);
    assert!(later.configuration_changes(1).is_err());

    // The entry with the incomplete update outlives the bound.
    let mut grown = updated.clone();
    grown.isolation = edge_group();
    let grown = grown.normalized().unwrap();
    commit(&mut stored, "grow", &grown, &[]);
    assert_eq!(stored.configuration_changes(1).unwrap().len(), 2);
    let wrong = ComponentUpdateCompletion {
        component_id: id.clone(),
        operation_id: "other".into(),
    };
    assert!(matches!(
        stored
            .complete_updates(3, &[wrong])
            .unwrap_err()
            .downcast_ref(),
        Some(ManagementError::RequestConflict)
    ));
    let completed = stored
        .complete_updates(3, &[accepted.completion()])
        .unwrap();
    assert!(completed.pending_updates.is_empty());
    assert_eq!(completed.revision, 3);
    // Completing again is harmless, and the completed entry is released.
    stored
        .complete_updates(3, &[accepted.completion()])
        .unwrap();
    let error = stored.configuration_changes(1).unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(ManagementError::ChangesNotRetained {
            requested: 1,
            retained_after: 2
        })
    ));
    assert_eq!(stored.configuration_changes(2).unwrap().len(), 1);
}

#[tokio::test]
async fn the_memory_store_keeps_its_bound_and_reports_the_gap() {
    let store = MemoryConfigStore::default();
    let session = store.open("bounded").await.unwrap();
    let plain = DesiredInstance::default();
    let required = DesiredInstance {
        isolation: edge_group(),
        ..DesiredInstance::default()
    };
    let required = required.normalized().unwrap();
    let total = crate::management::memory::MEMORY_JOURNAL_RETENTION.get() + 1;
    for index in 0..total {
        let current = session.load().await.unwrap();
        let desired = if index % 2 == 0 { &required } else { &plain };
        let request = format!("request-{index}");
        let change = configuration_change(&current, desired, &request, &[], Vec::new()).unwrap();
        session
            .commit(current.revision, &request, desired, None, change.as_ref())
            .await
            .unwrap();
    }
    let error = session.configuration_changes(0).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(ManagementError::ChangesNotRetained {
            requested: 0,
            retained_after: 1
        })
    ));
    let retained = session.configuration_changes(1).await.unwrap();
    assert_eq!(retained.len(), total - 1);
    assert_eq!(retained.last().unwrap().revision, total as u64);
    // The receipt keeps its change after the journal dropped it.
    assert_eq!(
        session
            .receipt("request-0")
            .await
            .unwrap()
            .unwrap()
            .change
            .unwrap()
            .revision,
        1
    );
}

/// Commits `desired` as the all-or-nothing request `request`.
fn commit_whole(
    stored: &mut StoredConfiguration,
    request: &str,
    desired: &DesiredInstance,
    updates: &[AcceptedComponentUpdate],
) -> ConfigurationChange {
    let current = stored.load().unwrap();
    let change = configuration_change(&current, desired, request, updates, Vec::new())
        .unwrap()
        .unwrap();
    let change = ConfigurationChange {
        mode: ChangeMode::AllOrNothing,
        ..change
    };
    stored
        .commit(current.revision, request, desired, None, Some(&change))
        .unwrap();
    change
}

/// Puts the configuration before the open entry `change` back.
fn put_back(stored: &mut StoredConfiguration, change: &ConfigurationChange) -> ConfigurationChange {
    let previous = stored
        .load()
        .unwrap()
        .open_change()
        .unwrap()
        .previous
        .clone();
    let request = format!("back-{}", change.revision);
    let back = reversal(change, &request, PutBackReason::TimeLimit, false).unwrap();
    stored
        .commit(change.revision, &request, &previous, None, Some(&back))
        .unwrap();
    back
}

/// The error of `commit`, which changes nothing in `stored`.
#[track_caller]
fn refused(
    stored: &mut StoredConfiguration,
    commit: impl FnOnce(&mut StoredConfiguration) -> anyhow::Result<AcceptanceReceipt>,
) -> anyhow::Error {
    let before = stored.clone();
    let error = commit(stored).unwrap_err();
    assert_eq!(*stored, before, "a refusal stores nothing");
    error
}

fn is_in_progress(error: &anyhow::Error, open: u64) -> bool {
    matches!(error.downcast_ref(), Some(ManagementError::ChangeInProgress { revision }) if *revision == open)
}

fn is_not_open(error: &anyhow::Error, named: u64) -> bool {
    matches!(error.downcast_ref(), Some(ManagementError::ChangeNotOpen { revision }) if *revision == named)
}

const OLD: &str = "MATCH (n) RETURN n";
const NEW: &str = "MATCH (n:Item) RETURN n";

#[test]
fn an_open_change_is_stored_with_its_entry_in_one_write() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    let first = instance(&[(&id, OLD)]);
    commit(&mut stored, "seed", &first, &[]);
    assert_eq!(stored.load().unwrap().open_change(), None);

    let second = instance(&[(&id, NEW)]);
    let change = commit_whole(&mut stored, "whole", &second, &[]);
    let committed = stored.load().unwrap();
    assert_eq!((committed.revision, &committed.desired), (2, &second));
    let expected = OpenChange {
        revision: 2,
        previous: first,
    };
    assert_eq!(committed.open_change(), Some(&expected));
    assert_eq!(stored.configuration_changes(1).unwrap(), [change]);

    // The previous configuration is not stored a second time, and a store that
    // is read again derives the same one.
    let written = serde_json::to_value(&stored).unwrap();
    assert_eq!(written["open"], serde_json::json!(2));
    let read: StoredConfiguration = serde_json::from_value(written).unwrap();
    assert_eq!(read.load().unwrap(), committed);

    // A change that cannot be put back is not accepted.
    let mut other = StoredConfiguration::new(None, true);
    commit(&mut other, "seed", &second, &[]);
    let third = instance(&[(&id, "MATCH (n:Other) RETURN n")]);
    let from_first = CommittedConfiguration {
        revision: 1,
        desired: expected.previous,
        ..CommittedConfiguration::default()
    };
    let wrong = configuration_change(&from_first, &third, "wrong", &[], Vec::new()).unwrap();
    let wrong = wrong.map(|change| ConfigurationChange {
        mode: ChangeMode::AllOrNothing,
        ..change
    });
    let error = refused(&mut other, |other| {
        other.commit(1, "wrong", &third, None, wrong.as_ref())
    });
    assert!(error.to_string().contains("cannot be put back"), "{error}");
}

#[test]
fn ending_a_change_clears_the_mark() {
    let (kept, removed) = (ComponentId::generate(), ComponentId::generate());
    let mut stored = StoredConfiguration::new(None, true);
    let first = instance(&[(&kept, OLD), (&removed, OLD)]);
    commit(&mut stored, "seed", &first, &[]);
    assert!(is_not_open(&stored.end_change(1).unwrap_err(), 1));

    let second = instance(&[(&kept, OLD)]);
    commit_whole(&mut stored, "whole", &second, &[]);
    assert!(is_not_open(&stored.end_change(1).unwrap_err(), 1));
    assert!(stored.load().unwrap().open_change().is_some());

    let ended = stored.end_change(2).unwrap();
    assert_eq!((ended.revision, &ended.desired), (2, &second));
    assert_eq!(ended.open_change(), None);
    assert_eq!(stored.configuration_changes(0).unwrap().len(), 2);
    // The removal is not finished: it comes after the end of the change.
    assert_eq!(ended.pending_directives.len(), 1);
    assert_eq!(ended.pending_directives[0].component_id, removed);
    assert_eq!(ended.pending_directives[0].action, DirectiveAction::Erase);
    // Its answer can be lost, so it can be asked again.
    assert_eq!(stored.end_change(2).unwrap(), ended);

    commit(&mut stored, "next", &first, &[]);
    assert!(is_not_open(&stored.end_change(2).unwrap_err(), 2));
}

#[test]
fn a_second_entry_is_refused_while_a_change_is_open() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    let first = instance(&[(&id, OLD)]);
    commit(&mut stored, "seed", &first, &[]);
    let second = instance(&[(&id, NEW)]);
    let whole = commit_whole(&mut stored, "whole", &second, &[]);
    let current = stored.load().unwrap();

    // The configuration before the change too, when the entry does not say that
    // it reverses.
    for mode in [ChangeMode::BestEffort, ChangeMode::AllOrNothing] {
        let next = configuration_change(&current, &first, "next", &[], Vec::new()).unwrap();
        let next = next.map(|change| ConfigurationChange { mode, ..change });
        let error = refused(&mut stored, |stored| {
            stored.commit(2, "next", &first, None, next.as_ref())
        });
        assert!(is_in_progress(&error, 2), "{error}");
    }
    let error = refused(&mut stored, |stored| {
        stored.commit(2, "same", &second, None, None)
    });
    assert!(is_in_progress(&error, 2), "{error}");
    // An old revision is the answer before that.
    let error = refused(&mut stored, |stored| {
        stored.commit(1, "stale", &second, None, None)
    });
    assert!(matches!(
        error.downcast_ref(),
        Some(ManagementError::RevisionConflict { .. })
    ));
    // The request of the open change gets its receipt again.
    let repeated = stored
        .commit(1, "whole", &second, None, Some(&whole))
        .unwrap();
    assert_eq!(repeated.change, Some(whole));

    stored.end_change(2).unwrap();
    commit(&mut stored, "next", &first, &[]);
    assert_eq!(stored.load().unwrap().revision, 3);
}

#[test]
fn an_entry_that_reverses_must_name_the_open_entry() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    let first = instance(&[(&id, OLD)]);
    commit(&mut stored, "seed", &first, &[]);
    let second = instance(&[(&id, NEW)]);

    // No change is open.
    let grown = commit(&mut stored, "grown", &second, &[]).change.unwrap();
    let back = reversal(&grown, "back", PutBackReason::Withdrawn, false).unwrap();
    let error = refused(&mut stored, |stored| {
        stored.commit(2, "back", &first, None, Some(&back))
    });
    assert!(is_not_open(&error, 2), "{error}");

    let third = instance(&[(&id, "MATCH (n:Other) RETURN n")]);
    let whole = commit_whole(&mut stored, "whole", &third, &[]);
    let back = reversal(&whole, "back", PutBackReason::Withdrawn, false).unwrap();
    let wrong = ConfigurationChange {
        reverses: Some(2),
        ..back.clone()
    };
    let error = refused(&mut stored, |stored| {
        stored.commit(3, "back", &second, None, Some(&wrong))
    });
    assert!(is_not_open(&error, 2), "{error}");
    let refusals = [
        (
            &first,
            back.clone(),
            "does not put back the configuration before it",
        ),
        (
            &second,
            ConfigurationChange {
                mode: ChangeMode::AllOrNothing,
                ..back.clone()
            },
            "is not best effort",
        ),
        (
            &second,
            ConfigurationChange {
                reason: None,
                ..back.clone()
            },
            "has a reason exactly when it reverses another",
        ),
    ];
    for (desired, wrong, text) in refusals {
        let error = refused(&mut stored, |stored| {
            stored.commit(3, "back", desired, None, Some(&wrong))
        });
        assert!(error.to_string().contains(text), "{error}");
    }

    stored
        .commit(3, "back", &second, None, Some(&back))
        .unwrap();
    let committed = stored.load().unwrap();
    assert_eq!((committed.revision, &committed.desired), (4, &second));
    assert_eq!(committed.open_change(), None);
    // It is put back once, and it is not applied any more.
    assert!(is_not_open(&stored.end_change(3).unwrap_err(), 3));
}

#[test]
fn the_journal_folds_to_the_stored_state_with_a_put_back() {
    let [changed, removed, added] = [(); 3].map(|()| ComponentId::generate());
    let mut stored = StoredConfiguration::new(None, true);
    let first = instance(&[(&changed, OLD), (&removed, OLD)]);
    commit(&mut stored, "seed", &first, &[]);
    let second = instance(&[(&changed, NEW), (&added, OLD)]);
    let accepted = update(&changed, "update", OLD, NEW);
    let whole = commit_whole(
        &mut stored,
        "whole",
        &second,
        std::slice::from_ref(&accepted),
    );
    let open = stored.load().unwrap();
    assert_eq!(open.pending_updates, [accepted]);
    assert_eq!(open.pending_directives.len(), 1);
    assert_eq!(open.pending_directives[0].component_id, removed);

    let back = put_back(&mut stored, &whole);
    let committed = stored.load().unwrap();
    assert_eq!((committed.revision, &committed.desired), (3, &first));
    assert_eq!(committed.open_change(), None);
    // The update of the reversed entry is not applied and `removed` keeps its
    // data. Only what the change added is erased, and `changed` keeps its data when it
    // is updated back.
    assert_eq!(committed.pending_updates, accepted_updates(&back).unwrap());
    assert_eq!(committed.pending_updates.len(), 1);
    assert_eq!(committed.pending_updates[0].plan.loses, Loss::None);
    let updated_back = committed.pending_updates[0].completion();
    stored.complete_updates(3, &[updated_back]).unwrap();
    assert_eq!(committed.pending_directives.len(), 1);
    assert_eq!(committed.pending_directives[0].component_id, added);

    // The entry of the change stays as it was, and the next one says that it
    // reverses it.
    let changes = stored.configuration_changes(0).unwrap();
    assert_eq!(changes[1..], [whole, back]);
    assert_eq!(changes[2].reverses, Some(changes[1].revision));
    assert_eq!(replayed(&changes), first);
    assert_eq!(replayed(&changes[..2]), second);

    // A put-back can plan an update of a component whose update it reverses.
    let whole = commit_whole(
        &mut stored,
        "again",
        &second,
        &[update(&changed, "update-again", OLD, NEW)],
    );
    let planned = update(&changed, "update-back", NEW, OLD);
    let mut back = reversal(&whole, "back-again", PutBackReason::Withdrawn, false).unwrap();
    let plan = AcceptedPlan::new("update-back", planned.plan.loses);
    let key = RecordKey::Component(changed);
    let operation = back
        .operations
        .iter_mut()
        .find(|operation| operation.key() == key);
    assert!(operation.unwrap().set_plan(plan));
    stored
        .commit(4, "back-again", &first, None, Some(&back))
        .unwrap();
    assert_eq!(stored.load().unwrap().pending_updates, [planned]);
}

/// A configuration of one component whose update `first` is not complete, and the
/// all-or-nothing change `whole` that updates it again.
fn with_an_unfinished_update() -> (StoredConfiguration, ConfigurationChange, [String; 2]) {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    commit(&mut stored, "seed", &instance(&[(&id, OLD)]), &[]);
    let first = update(&id, "first", OLD, NEW);
    commit(&mut stored, "first", &instance(&[(&id, NEW)]), &[first]);
    let latest = "MATCH (n:Other) RETURN n";
    let second = update(&id, "second", NEW, latest);
    let desired = instance(&[(&id, latest)]);
    let whole = commit_whole(&mut stored, "whole", &desired, &[second]);
    (stored, whole, ["first", "second"].map(str::to_owned))
}

fn pending(stored: &StoredConfiguration) -> Vec<String> {
    let updates = stored.load().unwrap().pending_updates.into_iter();
    let mut operations: Vec<_> = updates.map(|update| update.operation_id).collect();
    operations.sort();
    operations
}

/// The graph goes on with the configuration from before an open change, so the update from
/// before it stays incomplete, and its completion leaves that of the change.
#[test]
fn an_all_or_nothing_change_closes_no_earlier_update() {
    let (mut stored, _, [first, second]) = with_an_unfinished_update();
    assert_eq!(pending(&stored), [first.clone(), second.clone()]);
    let updates = stored.load().unwrap().pending_updates;
    let earlier = updates.iter().find(|it| it.operation_id == first).unwrap();
    stored.complete_updates(3, &[earlier.completion()]).unwrap();
    assert_eq!(pending(&stored), [second]);
    let mut unknown = earlier.completion();
    unknown.operation_id = "unknown".into();
    let error = stored.complete_updates(3, &[unknown]).unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(ManagementError::RequestConflict)
    ));
}

#[test]
fn the_end_of_an_all_or_nothing_change_closes_what_it_replaces() {
    let (mut stored, _, [_, second]) = with_an_unfinished_update();
    stored.end_change(3).unwrap();
    assert_eq!(pending(&stored), std::slice::from_ref(&second));
    stored.end_change(3).unwrap();
    assert_eq!(pending(&stored), [second]);
}

/// The same for a removal: the end of its change closes the update, and a put-back leaves it.
#[test]
fn an_all_or_nothing_removal_closes_the_update_of_the_component_at_its_end() {
    let id = ComponentId::generate();
    let mut stored = StoredConfiguration::new(None, true);
    commit(&mut stored, "seed", &instance(&[(&id, OLD)]), &[]);
    let first = update(&id, "first", OLD, NEW);
    commit(&mut stored, "first", &instance(&[(&id, NEW)]), &[first]);
    let whole = commit_whole(&mut stored, "whole", &instance(&[]), &[]);
    assert_eq!(pending(&stored), ["first"]);
    let mut back = stored.clone();
    put_back(&mut back, &whole);
    assert_eq!(pending(&back), ["first"]);
    stored.end_change(3).unwrap();
    assert_eq!(pending(&stored), Vec::<String>::new());
}

#[test]
fn a_put_back_closes_only_the_work_of_the_change_that_it_reverses() {
    let (mut stored, whole, [first, _]) = with_an_unfinished_update();
    let back = put_back(&mut stored, &whole);
    let its_own = accepted_updates(&back).unwrap()[0].completion();
    let mut both = vec![first.clone(), its_own.operation_id.clone()];
    both.sort();
    assert_eq!(pending(&stored), both);
    stored.complete_updates(4, &[its_own]).unwrap();
    assert_eq!(pending(&stored), [first]);
}

#[test]
fn retention_keeps_the_entry_of_an_open_change() {
    let id = ComponentId::generate();
    let bound = NonZeroUsize::new(1).unwrap();
    let mut stored = StoredConfiguration::new(Some(bound), true);
    let first = instance(&[(&id, OLD)]);
    commit(&mut stored, "seed", &first, &[]);
    let second = instance(&[(&id, NEW)]);
    let whole = commit_whole(&mut stored, "whole", &second, &[]);
    // The first entry is gone, and the previous configuration is still known.
    assert!(stored.configuration_changes(0).is_err());
    assert_eq!(
        stored.load().unwrap().open_change().unwrap().previous,
        first
    );

    // A change and its reversal are kept, and dropped, together.
    let back = put_back(&mut stored, &whole);
    assert_eq!(stored.configuration_changes(1).unwrap(), [whole, back]);
    commit(&mut stored, "next", &second, &[]);
    let error = stored.configuration_changes(2).unwrap_err();
    assert!(matches!(
        error.downcast_ref(),
        Some(ManagementError::ChangesNotRetained {
            requested: 2,
            retained_after: 3
        })
    ));
    assert_eq!(stored.configuration_changes(3).unwrap().len(), 1);
}

#[tokio::test]
async fn a_snapshot_has_no_open_change() {
    let store = MemoryConfigStore::default();
    let session = store.open("snapshots").await.unwrap();
    let current = session.load().await.unwrap();
    let desired = instance(&[(&ComponentId::generate(), OLD)]);
    let change = configuration_change(&current, &desired, "whole", &[], Vec::new())
        .unwrap()
        .map(|change| ConfigurationChange {
            mode: ChangeMode::AllOrNothing,
            ..change
        });
    session
        .commit(0, "whole", &desired, None, change.as_ref())
        .await
        .unwrap();
    let saved = session.snapshot("during").await.unwrap();
    assert_eq!((saved.revision, saved.open_change()), (1, None));
    assert_eq!(saved.desired, desired);
    assert_eq!(session.load_snapshot("during").await.unwrap(), Some(saved));
    assert!(session.load().await.unwrap().open_change().is_some());
    let ended = session.end_change(1).await.unwrap();
    assert_eq!(ended.open_change(), None);
    assert_eq!(session.load().await.unwrap(), ended);
}
