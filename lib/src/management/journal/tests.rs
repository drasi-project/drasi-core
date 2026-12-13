// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, num::NonZeroUsize};

use drasi_contracts::configuration_change::ConfigurationOperation;

use super::*;
use crate::graph::{
    ComponentAddition, ComponentDescriptor, ComponentId, ComponentName, ComponentRole,
    ComponentSpecification, ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan,
    ConfigurationValue, ImplementationIdentity, PipeCapability, PipeRequirements,
};
use crate::management::{memory::MemoryConfigStore, ConfigurationStore, InitialConfiguration};

fn specification(id: &ComponentId, query: &str) -> ComponentSpecification {
    ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(id.clone(), Vec::new()).unwrap(),
        role: ComponentRole::Transformer,
        completion: None,
        implementation: ImplementationIdentity::try_new("test.lib/journal", "1").unwrap(),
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
        desired.topology.components.push(
            ComponentAddition::declaration(
                ComponentName::try_new(format!("component-{index}")).unwrap(),
                specification(id, query),
            )
            .definition,
        );
    }
    desired.normalized().unwrap()
}

/// The accepted update of component `id` from `before` to `after`.
fn update(id: &ComponentId, operation: &str, before: &str, after: &str) -> AcceptedComponentUpdate {
    AcceptedComponentUpdate {
        component_id: id.clone(),
        operation_id: operation.into(),
        plan: ComponentUpdatePlan {
            mode: ComponentUpdateMode::Restart,
            data: ComponentUpdateData::Preserve,
        },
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
    grown.topology.requirements = PipeRequirements::new([PipeCapability::Backpressure]);
    let grown = grown.normalized().unwrap();
    commit(&mut stored, "grow", &grown, &[]);
    let mut updated =
        instance(&[(&first, "MATCH (n:Item) RETURN n"), (&second, "MATCH (m) RETURN m")]);
    updated.topology.requirements = grown.topology.requirements.clone();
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
        vec![ChangeDirective::Retire],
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
        vec![
            ChangeDirective::Replace(vec![unknown.clone()]),
            ChangeDirective::EraseData(vec![DataTargetId::Component(id.clone())]),
        ],
    )
    .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains(&format!(
            "`replace` names component {unknown}, which the configuration does not have"
        )) && message.contains(&format!(
            "`eraseData` names component {id}, which the request does not remove"
        )),
        "{message}"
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

    // A second update of the component is refused while the first is
    // incomplete.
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
    let error = stored
        .commit(2, "again", &again, None, change.as_ref())
        .unwrap_err();
    assert!(
        error.to_string().contains(&format!(
            "component {id} already has an incomplete accepted update (operation update)"
        )),
        "{error}"
    );

    // The entry with the incomplete update outlives the bound.
    let mut grown = updated.clone();
    grown.topology.requirements = PipeRequirements::new([PipeCapability::Backpressure]);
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
    let mut required = DesiredInstance::default();
    required.topology.requirements = PipeRequirements::new([PipeCapability::Backpressure]);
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
