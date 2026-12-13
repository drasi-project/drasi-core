// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![deny(missing_docs, clippy::unwrap_used, clippy::expect_used)]

//! The configuration change each accepted request produces (7.1), and the
//! journal a configuration store keeps of them (7.6).
//!
//! [`configuration_change`] is the one place a change is computed: the
//! configuration owner calls it for every request it commits, and seeding
//! calls it with an empty current configuration. A store writes the change
//! as an immutable journal entry in the same transaction as the new state
//! and the receipt. The component updates a change accepts are its planned
//! `updated` component operations; an update is incomplete until
//! [`super::ConfigurationSession::complete_updates`] marks its operation,
//! so the journal and its completion marks are the only record of accepted
//! updates.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroUsize,
};

use drasi_contracts::configuration_change::{
    AcceptedPlan, ChangeDirective, ChangeRecord, ConfigurationChange, ConfigurationOperation,
    DataTargetId, RecordKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    AcceptanceReceipt, AcceptedComponentCreation, AcceptedComponentUpdate, AcceptedDirective,
    CommittedConfiguration, ComponentUpdateCompletion, ComponentUpdateDefinition, DesiredInstance,
    DirectiveAction, ManagementError,
};
use crate::graph::ComponentId;

/// The change request `request_id` makes from `current` to `proposed`, or
/// None when `proposed` equals the current desired state and the request
/// carries no directive.
///
/// The operations are the difference of the two stored states
/// ([`super::diff`]): the journal records the stored configuration, so
/// folding [`super::apply_change`] over it from an empty configuration gives
/// the stored state. Each accepted component update's plan is attached to
/// its component's `updated` operation. The directives are kept as given
/// (7.5): a `replace` or `restart` of a component with a planned update is
/// part of its plan, and every other is executed after the commit
/// ([`accepted_directives`]).
///
/// # Errors
///
/// Returns [`crate::DrasiError::InvalidConfig`] when a state cannot be split
/// into records, an accepted update has no `updated` operation of its
/// component, or a directive names a component or store the request cannot
/// apply it to.
pub fn configuration_change(
    current: &CommittedConfiguration,
    proposed: &DesiredInstance,
    request_id: &str,
    updates: &[AcceptedComponentUpdate],
    directives: Vec<ChangeDirective>,
) -> crate::error::Result<Option<ConfigurationChange>> {
    if current.desired == *proposed && directives.is_empty() {
        return Ok(None);
    }
    let mut operations = super::diff(&current.desired, proposed)?;
    for update in updates {
        let operation = operations
            .iter_mut()
            .find(|operation| operation.key() == RecordKey::Component(update.component_id.clone()));
        let attached = operation.is_some_and(|operation| {
            operation.set_plan(AcceptedPlan::new(update.operation_id.clone(), update.plan))
        });
        if !attached {
            return Err(crate::DrasiError::invalid_config(format!(
                "the accepted update of component {} has no update of that component in the change",
                update.component_id
            )));
        }
    }
    check_directives(current, proposed, &directives)?;
    let revision = current
        .revision
        .checked_add(1)
        .ok_or_else(|| crate::DrasiError::invalid_state("configuration revision exhausted"))?;
    Ok(Some(ConfigurationChange {
        revision,
        from_revision: current.revision,
        request_id: request_id.to_owned(),
        operations,
        directives,
    }))
}

/// Refuses a directive naming something it cannot apply to: `replace` and
/// `restart` a component the request keeps, `eraseData` and `keepData` a
/// component or store it removes.
fn check_directives(
    current: &CommittedConfiguration,
    proposed: &DesiredInstance,
    directives: &[ChangeDirective],
) -> crate::error::Result<()> {
    if directives.is_empty() {
        return Ok(());
    }
    let before = super::configuration_records(&current.desired)?;
    let after = super::configuration_records(proposed)?;
    let mut problems = Vec::new();
    for directive in directives {
        match directive {
            ChangeDirective::Replace(components) | ChangeDirective::Restart(components) => {
                let word = match directive {
                    ChangeDirective::Replace(_) => "replace",
                    _ => "restart",
                };
                for component in components {
                    if !after.contains_key(&RecordKey::Component(component.clone())) {
                        problems.push(format!(
                            "`{word}` names component {component}, which the configuration does not have"
                        ));
                    }
                }
            }
            ChangeDirective::EraseData(targets) | ChangeDirective::KeepData(targets) => {
                let word = match directive {
                    ChangeDirective::EraseData(_) => "eraseData",
                    _ => "keepData",
                };
                for target in targets {
                    let (key, what) = match target {
                        DataTargetId::Component(id) => {
                            (RecordKey::Component(id.clone()), format!("component {id}"))
                        }
                        DataTargetId::Store(id) => {
                            (RecordKey::Resource(id.clone()), format!("store {id}"))
                        }
                    };
                    let removed = before.get(&key).is_some_and(|record| match target {
                        DataTargetId::Component(_) => true,
                        DataTargetId::Store(_) => matches!(
                            record,
                            ChangeRecord::Resource(resource) if resource.declaration.is_some()
                        ),
                    }) && !after.contains_key(&key);
                    if !removed {
                        problems.push(format!(
                            "`{word}` names {what}, which the request does not remove"
                        ));
                    }
                }
            }
            ChangeDirective::Retire => {}
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(crate::DrasiError::invalid_config(format!(
            "the request's directives are refused: {}",
            problems.join("; ")
        )))
    }
}

/// The component updates `change` accepts: each `updated` component
/// operation with a plan, with the factory specifications of its before and
/// after images.
///
/// # Errors
///
/// Returns an error when a planned operation's images do not describe a
/// component built by a factory.
pub fn accepted_updates(
    change: &ConfigurationChange,
) -> anyhow::Result<Vec<AcceptedComponentUpdate>> {
    let mut updates = Vec::new();
    for operation in &change.operations {
        let ConfigurationOperation::Updated {
            before: ChangeRecord::Component(before),
            after: ChangeRecord::Component(after),
            plan: Some(plan),
        } = operation
        else {
            continue;
        };
        updates.push(AcceptedComponentUpdate {
            component_id: after.id.clone(),
            operation_id: plan.operation_id.clone(),
            plan: plan.plan(),
            current: ComponentUpdateDefinition::Component(super::change::record_specification(
                before,
            )?),
            proposed: ComponentUpdateDefinition::Component(super::change::record_specification(
                after,
            )?),
        });
    }
    Ok(updates)
}

/// The directives `change` accepts that are executed after its commit, one
/// for each component: `eraseData` of each component it names, and
/// `replace` or `restart` of each component the change gives no planned
/// update. Each has an operation ID derived from the request, the action and
/// the component.
pub fn accepted_directives(change: &ConfigurationChange) -> Vec<AcceptedDirective> {
    let planned: BTreeSet<&ComponentId> = change
        .operations
        .iter()
        .filter_map(|operation| match operation {
            ConfigurationOperation::Updated {
                after: ChangeRecord::Component(component),
                plan: Some(_),
                ..
            } => Some(&component.id),
            _ => None,
        })
        .collect();
    let mut accepted: Vec<AcceptedDirective> = Vec::new();
    for directive in &change.directives {
        let (action, components): (DirectiveAction, Vec<&ComponentId>) = match directive {
            ChangeDirective::Replace(components) => {
                (DirectiveAction::Replace, components.iter().collect())
            }
            ChangeDirective::Restart(components) => {
                (DirectiveAction::Restart, components.iter().collect())
            }
            ChangeDirective::EraseData(targets) => (
                DirectiveAction::EraseData,
                targets
                    .iter()
                    .filter_map(|target| match target {
                        DataTargetId::Component(component) => Some(component),
                        DataTargetId::Store(_) => None,
                    })
                    .collect(),
            ),
            ChangeDirective::KeepData(_) | ChangeDirective::Retire => continue,
        };
        for component in components {
            if action != DirectiveAction::EraseData && planned.contains(component)
                || accepted
                    .iter()
                    .any(|each| &each.component_id == component && each.action == action)
            {
                continue;
            }
            let mut digest = Sha256::new();
            digest.update(b"drasi/directive/1\0");
            digest.update(change.request_id.as_bytes());
            digest.update(b"\0");
            digest.update(format!("{action:?}").as_bytes());
            digest.update(b"\0");
            digest.update(component.as_str().as_bytes());
            accepted.push(AcceptedDirective {
                component_id: component.clone(),
                operation_id: format!("{:x}", digest.finalize()),
                action,
            });
        }
    }
    accepted
}

/// The operations `change` accepts that complete later: its component
/// updates and its directives.
///
/// # Errors
///
/// As for [`accepted_updates`].
pub fn accepted_operations(change: &ConfigurationChange) -> anyhow::Result<Vec<String>> {
    Ok(accepted_updates(change)?
        .into_iter()
        .map(|update| update.operation_id)
        .chain(
            accepted_directives(change)
                .into_iter()
                .map(|directive| directive.operation_id),
        )
        .collect())
}

/// Whether `change` accepts work that completes later, refusing a component
/// update for a component whose earlier update is still `incomplete`.
///
/// # Errors
///
/// As for [`new_updates`].
pub fn new_work(
    incomplete: &[AcceptedComponentUpdate],
    change: &ConfigurationChange,
) -> anyhow::Result<bool> {
    Ok(!new_updates(incomplete, change)?.is_empty() || !accepted_directives(change).is_empty())
}

/// The revision a commit of `desired` with `change` stores, when the store
/// is at `current_revision` with `current`: the same revision when `change`
/// is None and `desired` equals `current`, else the change's revision,
/// which must follow `current_revision`, under `request_id`.
///
/// # Errors
///
/// Returns an error naming the mismatch when the change and the commit
/// disagree.
pub fn committed_revision(
    current_revision: u64,
    current: &DesiredInstance,
    request_id: &str,
    desired: &DesiredInstance,
    change: Option<&ConfigurationChange>,
) -> anyhow::Result<u64> {
    let Some(change) = change else {
        anyhow::ensure!(
            desired == current,
            "the commit changes the desired configuration and carries no configuration change"
        );
        return Ok(current_revision);
    };
    anyhow::ensure!(
        change.from_revision == current_revision
            && Some(change.revision) == current_revision.checked_add(1),
        "the configuration change is from revision {} to {}, and the store is at revision {current_revision}",
        change.from_revision,
        change.revision
    );
    anyhow::ensure!(
        change.request_id == request_id,
        "the configuration change belongs to request {}, not {request_id}",
        change.request_id
    );
    Ok(change.revision)
}

/// The component updates `change` accepts, refusing one for a component
/// whose earlier update is still `incomplete`.
///
/// # Errors
///
/// Returns an error naming the component and its incomplete operation.
pub fn new_updates(
    incomplete: &[AcceptedComponentUpdate],
    change: &ConfigurationChange,
) -> anyhow::Result<Vec<AcceptedComponentUpdate>> {
    let updates = accepted_updates(change)?;
    for update in &updates {
        if let Some(earlier) = incomplete
            .iter()
            .find(|earlier| earlier.component_id == update.component_id)
        {
            anyhow::bail!(
                "component {} already has an incomplete accepted update (operation {})",
                update.component_id,
                earlier.operation_id
            );
        }
    }
    Ok(updates)
}

/// The operations of `completions` that complete one of the `incomplete`
/// updates or `directives`. A completion of an already completed operation
/// is harmless.
///
/// # Errors
///
/// Returns [`ManagementError::RequestConflict`] when a completion names a
/// component whose incomplete update has a different operation.
pub fn completed_operations(
    incomplete: &[AcceptedComponentUpdate],
    directives: &[AcceptedDirective],
    completions: &[ComponentUpdateCompletion],
) -> anyhow::Result<BTreeSet<String>> {
    let mut completed = BTreeSet::new();
    for completion in completions {
        if directives.iter().any(|directive| {
            directive.component_id == completion.component_id
                && directive.operation_id == completion.operation_id
        }) {
            completed.insert(completion.operation_id.clone());
            continue;
        }
        if let Some(pending) = incomplete
            .iter()
            .find(|pending| pending.component_id == completion.component_id)
        {
            anyhow::ensure!(
                pending.operation_id == completion.operation_id,
                ManagementError::RequestConflict
            );
            completed.insert(completion.operation_id.clone());
        }
    }
    Ok(completed)
}

/// What a configuration store keeps for one instance, for a store that
/// keeps it in memory or as one document: the committed state, the journal
/// of changes with the completion marks of their component updates, and
/// the receipts. Its methods implement the matching
/// [`super::ConfigurationSession`] operations.
///
/// With a retention bound the journal keeps at most that many entries, and
/// more only while its oldest entry has an incomplete update or directive; changes after
/// a revision it no longer holds are refused
/// ([`ManagementError::ChangesNotRetained`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredConfiguration {
    revision: u64,
    desired: DesiredInstance,
    entries: VecDeque<ConfigurationChange>,
    /// The completed operations of the retained entries.
    completed: BTreeSet<String>,
    /// The revision of the newest entry dropped by retention.
    dropped_through: u64,
    receipts: BTreeMap<String, (DesiredInstance, AcceptanceReceipt)>,
    retention: Option<NonZeroUsize>,
    durable: bool,
}

impl StoredConfiguration {
    /// An unconfigured instance whose journal keeps at most `retention`
    /// entries (None keeps every entry), and whose receipts promise
    /// `durable` acceptance.
    pub fn new(retention: Option<NonZeroUsize>, durable: bool) -> Self {
        Self {
            revision: 0,
            desired: DesiredInstance::default(),
            entries: VecDeque::new(),
            completed: BTreeSet::new(),
            dropped_through: 0,
            receipts: BTreeMap::new(),
            retention,
            durable,
        }
    }

    /// Whether any request was ever accepted, including an empty one.
    pub fn is_configured(&self) -> bool {
        !self.receipts.is_empty()
    }

    /// The committed configuration, with its incomplete updates.
    ///
    /// # Errors
    ///
    /// Returns an error when a journal entry's planned update cannot be read.
    pub fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        Ok(CommittedConfiguration {
            revision: self.revision,
            desired: self.desired.clone(),
            pending_updates: self.incomplete()?,
            pending_directives: self.incomplete_directives(),
        })
    }

    fn incomplete_directives(&self) -> Vec<AcceptedDirective> {
        let mut incomplete: Vec<_> = self
            .entries
            .iter()
            .flat_map(accepted_directives)
            .filter(|directive| !self.completed.contains(&directive.operation_id))
            .collect();
        incomplete.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        incomplete
    }

    fn incomplete(&self) -> anyhow::Result<Vec<AcceptedComponentUpdate>> {
        let mut incomplete = Vec::new();
        for entry in &self.entries {
            incomplete.extend(
                accepted_updates(entry)?
                    .into_iter()
                    .filter(|update| !self.completed.contains(&update.operation_id)),
            );
        }
        incomplete.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        Ok(incomplete)
    }

    /// Commits as [`super::ConfigurationSession::commit`] does.
    ///
    /// # Errors
    ///
    /// As for [`super::ConfigurationSession::commit`].
    pub fn commit(
        &mut self,
        expected_revision: u64,
        request_id: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        if let Some((previous, receipt)) = self.receipts.get(request_id) {
            anyhow::ensure!(
                previous == desired
                    && receipt.creation.as_ref() == creation
                    && receipt.change.as_ref() == change,
                ManagementError::RequestConflict
            );
            return Ok(receipt.clone());
        }
        anyhow::ensure!(
            self.revision == expected_revision,
            ManagementError::RevisionConflict {
                expected: expected_revision,
                actual: self.revision,
            }
        );
        let revision =
            committed_revision(self.revision, &self.desired, request_id, desired, change)?;
        if let Some(change) = change {
            new_updates(&self.incomplete()?, change)?;
            self.entries.push_back(change.clone());
        }
        self.revision = revision;
        self.desired = desired.clone();
        let receipt = AcceptanceReceipt {
            request_id: request_id.into(),
            revision,
            durable: self.durable,
            creation: creation.cloned(),
            change: change.cloned(),
        };
        self.receipts
            .insert(request_id.into(), (desired.clone(), receipt.clone()));
        self.retain()?;
        Ok(receipt)
    }

    /// Marks completed updates as
    /// [`super::ConfigurationSession::complete_updates`] does.
    ///
    /// # Errors
    ///
    /// As for [`super::ConfigurationSession::complete_updates`].
    pub fn complete_updates(
        &mut self,
        expected_revision: u64,
        completions: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration> {
        anyhow::ensure!(
            self.revision == expected_revision,
            ManagementError::RevisionConflict {
                expected: expected_revision,
                actual: self.revision
            }
        );
        let completed = completed_operations(
            &self.incomplete()?,
            &self.incomplete_directives(),
            completions,
        )?;
        self.completed.extend(completed);
        self.retain()?;
        self.load()
    }

    /// The stored receipt of request `request_id`.
    pub fn receipt(&self, request_id: &str) -> Option<AcceptanceReceipt> {
        self.receipts
            .get(request_id)
            .map(|(_, receipt)| receipt.clone())
    }

    /// The journaled changes after `after_revision`, as
    /// [`super::ConfigurationSession::configuration_changes`] returns them.
    ///
    /// # Errors
    ///
    /// Returns [`ManagementError::ChangesNotRetained`] when retention dropped
    /// a change after `after_revision`.
    pub fn configuration_changes(
        &self,
        after_revision: u64,
    ) -> anyhow::Result<Vec<ConfigurationChange>> {
        anyhow::ensure!(
            after_revision >= self.dropped_through,
            ManagementError::ChangesNotRetained {
                requested: after_revision,
                retained_after: self.dropped_through,
            }
        );
        Ok(self
            .entries
            .iter()
            .filter(|entry| entry.revision > after_revision)
            .cloned()
            .collect())
    }

    /// Drops the oldest entries beyond the retention bound, stopping at one
    /// with an incomplete update or directive.
    fn retain(&mut self) -> anyhow::Result<()> {
        let Some(bound) = self.retention else {
            return Ok(());
        };
        while self.entries.len() > bound.get() {
            let Some(oldest) = self.entries.front() else {
                break;
            };
            let operations = accepted_operations(oldest)?;
            if !operations
                .iter()
                .all(|operation| self.completed.contains(operation))
            {
                break;
            }
            for operation in &operations {
                self.completed.remove(operation);
            }
            self.dropped_through = oldest.revision;
            self.entries.pop_front();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
