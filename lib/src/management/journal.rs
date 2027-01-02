// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![deny(missing_docs, clippy::unwrap_used, clippy::expect_used)]

//! The configuration change each accepted request produces (7.1), and the
//! journal a configuration store keeps of them (7.6).
//!
//! `change_between` is the one place a change is computed: the
//! configuration owner calls it for every request it commits, and seeding
//! calls it, through [`configuration_change`], with an empty current
//! configuration. A store writes the change
//! as an immutable journal entry in the same transaction as the new state
//! and the receipt. The component updates a change accepts are its planned
//! `updated` component operations; an update is incomplete until
//! [`super::ConfigurationSession::complete_updates`] marks its operation, or
//! until a later change of the component is committed, which closes it
//! ([`replaced_operations`]). So the journal and its marks are the only record
//! of accepted updates.
//!
//! An all-or-nothing change is open from its commit until it is applied
//! ([`super::ConfigurationSession::end_change`]) or put back by the entry that
//! reverses it ([`reversal`]). A store keeps only the revision of the open
//! entry: [`open_change`] gives the configuration before it, and
//! [`open_after`] holds the rules of a commit.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroUsize,
};

use anyhow::Context;
use drasi_contracts::{
    configuration_change::{
        AcceptedPlan, ChangeDirective, ChangeMode, ChangeRecord, ConfigurationChange,
        ConfigurationOperation, PutBackReason, RecordKey,
    },
    contract::Loss,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    AcceptanceReceipt, AcceptedComponentCreation, AcceptedComponentUpdate, AcceptedDirective,
    CommittedConfiguration, ComponentUpdateCompletion, ComponentUpdateDefinition, DesiredInstance,
    DirectiveAction, ManagementError, OpenChange, UpdatePlan,
};
use crate::graph::ComponentId;

/// The change request `request_id` makes from `current` to `proposed`, or
/// None when `proposed` equals the current desired state and the request
/// carries no directive and no update.
///
/// The operations are the difference of the two stored states
/// ([`super::diff`]): the journal records the stored configuration, so
/// folding [`super::apply_change`] over it from an empty configuration gives
/// the stored state. Each accepted component update's plan is attached to
/// its component's `updated` operation; a component whose plan comes from a
/// change of its connections alone, or from a word of the request, gets one with equal images.
/// The directives are kept as given: that of a component with a planned update is
/// part of its plan, and every other is executed after the commit
/// ([`accepted_directives`]), as is the erasure of each component the change
/// deletes. The change is best effort and reverses nothing: the owner of the
/// configuration sets another mode, and [`reversal`] makes the entry that
/// reverses.
///
/// # Errors
///
/// Returns [`crate::DrasiError::InvalidConfig`] when a state cannot be split
/// into records, an accepted update has no `updated` operation of its
/// component, or a directive names a component the request cannot
/// apply it to.
pub fn configuration_change(
    current: &CommittedConfiguration,
    proposed: &DesiredInstance,
    request_id: &str,
    updates: &[AcceptedComponentUpdate],
    directives: Vec<ChangeDirective>,
) -> crate::error::Result<Option<ConfigurationChange>> {
    if current.desired == *proposed && directives.is_empty() && updates.is_empty() {
        return Ok(None);
    }
    change_between(current, proposed, request_id, updates, directives).map(Some)
}

/// The change from `current` to `proposed` of [`configuration_change`], also when nothing
/// differs. The configuration owner knows which form of `current` it uses, and judges with
/// that form whether a request changes anything.
pub(crate) fn change_between(
    current: &CommittedConfiguration,
    proposed: &DesiredInstance,
    request_id: &str,
    updates: &[AcceptedComponentUpdate],
    directives: Vec<ChangeDirective>,
) -> crate::error::Result<ConfigurationChange> {
    let mut operations = super::diff(&current.desired, proposed)?;
    // A component whose own record is unchanged is updated in the change
    // when its plan comes from a change of its inputs (its connections) or
    // from a word of the request.
    let mut records = None;
    for update in updates {
        let key = RecordKey::Component(update.component_id.clone());
        if operations.iter().any(|operation| operation.key() == key) {
            continue;
        }
        let (before, after) = match &records {
            Some(records) => records,
            None => records.insert((
                super::configuration_records(&current.desired)?,
                super::configuration_records(proposed)?,
            )),
        };
        if let (Some(before), Some(after)) = (before.get(&key), after.get(&key)) {
            let position = operations.partition_point(|operation| operation.key() < key);
            operations.insert(
                position,
                ConfigurationOperation::Updated {
                    before: before.clone(),
                    after: after.clone(),
                    plan: None,
                },
            );
        }
    }
    for update in updates {
        let operation = operations
            .iter_mut()
            .find(|operation| operation.key() == RecordKey::Component(update.component_id.clone()));
        let attached = operation.is_some_and(|operation| {
            let loses = update.plan.loses;
            operation.set_plan(AcceptedPlan::new(update.operation_id.clone(), loses))
        });
        if !attached {
            return Err(crate::DrasiError::invalid_config(format!(
                "the accepted update of component {} has no update of that component in the change",
                update.component_id
            )));
        }
    }
    check_directives(proposed, &directives)?;
    let revision = next_revision(current.revision)?;
    Ok(ConfigurationChange {
        revision,
        from_revision: current.revision,
        request_id: request_id.to_owned(),
        owner: None,
        mode: ChangeMode::BestEffort,
        reverses: None,
        reason: None,
        operations,
        directives,
        erased_unread: Vec::new(),
    })
}

fn next_revision(revision: u64) -> crate::error::Result<u64> {
    revision
        .checked_add(1)
        .ok_or_else(|| crate::DrasiError::invalid_state("configuration revision exhausted"))
}

/// The components whose update `change` plans.
fn accepted_plans(change: &ConfigurationChange) -> impl Iterator<Item = &ComponentId> {
    let operations = change.operations.iter();
    operations.filter_map(|operation| match operation {
        ConfigurationOperation::Updated {
            after: ChangeRecord::Component(component),
            plan: Some(_),
            ..
        } => Some(&component.id),
        _ => None,
    })
}

/// The operation ID of the update of `component` that the request `request_id` plans.
pub(crate) fn update_operation_id(request_id: &str, component: &ComponentId) -> String {
    let mut digest = Sha256::new();
    digest.update(b"drasi/component-update/1\0");
    digest.update(request_id.as_bytes());
    digest.update(b"\0");
    digest.update(component.as_str().as_bytes());
    format!("{:x}", digest.finalize())
}

/// The entry that puts back the configuration before `change`, as request
/// `request_id`: the next revision, whose operations undo those of `change`.
///
/// Until the apply of `change` has begun, a put-back erases no data of the
/// configuration that it restores (`lib/spec/drasilib_unit.qnt`,
/// `putBackErasesNoData`): each component whose update `change` plans keeps its
/// data when it is updated back, whatever that plan loses. When `has_begun`, each
/// loses going back what it loses in `change` (rule 61), because it may have lost
/// it already. The directives of `change` are not in the entry.
///
/// # Errors
///
/// Returns an error when no revision follows that of `change`.
pub fn reversal(
    change: &ConfigurationChange,
    request_id: &str,
    reason: PutBackReason,
    has_begun: bool,
) -> crate::error::Result<ConfigurationChange> {
    let operations = change.operations.iter();
    let planned: BTreeMap<RecordKey, Loss> = operations
        .filter_map(|operation| match operation {
            ConfigurationOperation::Updated {
                plan: Some(plan), ..
            } => Some((operation.key(), plan.loses)),
            _ => None,
        })
        .collect();
    let mut operations = change.reversed_operations();
    for operation in &mut operations {
        let key = operation.key();
        if let (RecordKey::Component(component), Some(loses)) = (&key, planned.get(&key)) {
            let operation_id = update_operation_id(request_id, component);
            let loses = if has_begun { *loses } else { Loss::None };
            operation.set_plan(AcceptedPlan::new(operation_id, loses));
        }
    }
    Ok(ConfigurationChange {
        revision: next_revision(change.revision)?,
        from_revision: change.revision,
        request_id: request_id.to_owned(),
        owner: change.owner.clone(),
        mode: ChangeMode::BestEffort,
        reverses: Some(change.revision),
        reason: Some(reason),
        operations,
        directives: Vec::new(),
        erased_unread: Vec::new(),
    })
}

/// The open change whose journal entry is `entry`, when the committed desired
/// configuration is `desired`.
///
/// # Errors
///
/// Returns an error when `entry` is not the change that gave `desired`.
pub fn open_change(
    desired: &DesiredInstance,
    entry: &ConfigurationChange,
) -> crate::error::Result<OpenChange> {
    Ok(OpenChange {
        revision: entry.revision,
        previous: super::apply_change(desired, &entry.reversed_operations())?,
    })
}

/// The revision of the change that is open after a commit of `desired` with
/// `change`, when the store has `current` and the change `open`. A store writes
/// it with the entry.
///
/// An all-or-nothing change is open from its commit. While a change is open,
/// only the entry that reverses it is accepted, and that entry ends it. The
/// operations of the reversed entry are then void, whether they completed or
/// not: its updates are not applied, and what it deleted is not erased.
///
/// # Errors
///
/// Returns [`ManagementError::ChangeInProgress`] for any other commit while a
/// change is open, [`ManagementError::ChangeNotOpen`] for an entry that
/// reverses a change that is not open, and an error for an entry that does not
/// put back the configuration before the open change, or whose own reversal
/// would not give `current`.
pub fn open_after(
    current: &DesiredInstance,
    open: Option<&OpenChange>,
    desired: &DesiredInstance,
    change: Option<&ConfigurationChange>,
) -> anyhow::Result<Option<u64>> {
    if let Some(change) = change {
        anyhow::ensure!(
            change.reverses.is_some() == change.reason.is_some(),
            "a configuration change has a reason exactly when it reverses another"
        );
        if let Some(reversed) = change.reverses {
            let open = open
                .filter(|open| open.revision == reversed)
                .ok_or(ManagementError::ChangeNotOpen { revision: reversed })?;
            anyhow::ensure!(
                change.mode == ChangeMode::BestEffort,
                "the configuration change that reverses revision {reversed} is not best effort"
            );
            anyhow::ensure!(
                *desired == open.previous,
                "the configuration change that reverses revision {reversed} does not put back the configuration before it"
            );
            return Ok(None);
        }
    }
    if let Some(open) = open {
        return Err(ManagementError::ChangeInProgress {
            revision: open.revision,
        }
        .into());
    }
    match change {
        Some(change) if change.mode == ChangeMode::AllOrNothing => {
            anyhow::ensure!(
                open_change(desired, change)?.previous == *current,
                "the all-or-nothing change cannot be put back: its operations do not lead from the current configuration to the new one"
            );
            Ok(Some(change.revision))
        }
        _ => Ok(None),
    }
}

/// Refuses a directive that names a component which the request does not keep.
fn check_directives(
    proposed: &DesiredInstance,
    directives: &[ChangeDirective],
) -> crate::error::Result<()> {
    if directives.is_empty() {
        return Ok(());
    }
    let after = super::configuration_records(proposed)?;
    let mut problems = Vec::new();
    for directive in directives {
        let word = match directive {
            ChangeDirective::Replace(_) => "replace",
            ChangeDirective::BeginAgain(_) => "begin_again",
            ChangeDirective::Restart(_) => "restart",
        };
        for component in directive.components() {
            if !after.contains_key(&RecordKey::Component(component.clone())) {
                problems.push(format!(
                    "`{word}` names component {component}, which the configuration does not have"
                ));
            }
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
/// operation with a plan, with the component type specifications of its before and
/// after images. A `restart` directive of the change that names the component is a part of
/// its plan.
///
/// # Errors
///
/// Returns an error when a planned operation's images do not describe a
/// component built by a component type.
pub fn accepted_updates(
    change: &ConfigurationChange,
) -> anyhow::Result<Vec<AcceptedComponentUpdate>> {
    let directives = change.directives.iter();
    let restarted: BTreeSet<&ComponentId> = directives
        .filter_map(|directive| match directive {
            ChangeDirective::Restart(components) => Some(components),
            ChangeDirective::Replace(_) | ChangeDirective::BeginAgain(_) => None,
        })
        .flatten()
        .collect();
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
            plan: UpdatePlan::new(plan.loses, restarted.contains(&after.id)),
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

/// The one-time operations `change` accepts that are executed after its
/// commit, one for each component: the erasure of everything each component
/// it deletes holds (a child instance erases the isolated components it
/// ran, in its own change), and the directive of each component the
/// change gives no planned update. Each has an operation ID derived from the
/// request, the action and the component.
pub fn accepted_directives(change: &ConfigurationChange) -> Vec<AcceptedDirective> {
    let planned: BTreeSet<&ComponentId> = accepted_plans(change).collect();
    let deleted: Vec<&ComponentId> = change
        .operations
        .iter()
        .filter_map(|operation| match operation {
            // A child instance erases the components it ran (4.6).
            ConfigurationOperation::Deleted {
                before: ChangeRecord::Component(component),
            } if component.isolation.is_none() => Some(&component.id),
            _ => None,
        })
        .collect();
    let mut accepted: Vec<AcceptedDirective> = Vec::new();
    let erasures = std::iter::once((DirectiveAction::Erase, deleted));
    let directed = change.directives.iter().map(|directive| {
        let action = match directive {
            ChangeDirective::Replace(_) => DirectiveAction::Replace,
            ChangeDirective::BeginAgain(_) => DirectiveAction::BeginAgain,
            ChangeDirective::Restart(_) => DirectiveAction::Restart,
        };
        (action, directive.components().iter().collect())
    });
    for (action, components) in erasures.chain(directed) {
        for component in components {
            if action != DirectiveAction::Erase && planned.contains(component)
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

/// The operations of the `incomplete` updates that a commit of `change` closes: those of
/// each component whose settings `change` changes, whose update it plans, or that it deletes
/// (`apply` in `lib/spec/unit_change.qnt`). The newest
/// accepted definition is what the graph works toward, so the earlier update ends as replaced
/// and nobody carries it out: the plan of the later one was made from what the component runs
/// with (`lib/spec/drasilib_unit.qnt`, `accept`). A store marks these operations in the write
/// of the entry of `change`. The entry that accepted them stays as it is.
///
/// A new name alone replaces no update. An all-or-nothing change replaces none before it is
/// applied ([`replaced_at_the_end`]): the graph goes on with the configuration from before it.
/// An entry that reverses such a change replaces none either, so a put-back leaves the work
/// that there was before the change.
///
/// # Errors
///
/// Returns an error when an image of an updated component does not describe a component that
/// a component type builds.
pub fn replaced_operations(
    incomplete: &[AcceptedComponentUpdate],
    change: &ConfigurationChange,
) -> anyhow::Result<Vec<String>> {
    if change.mode == ChangeMode::AllOrNothing || change.reverses.is_some() {
        return Ok(Vec::new());
    }
    replaced_at_the_end(incomplete, change)
}

/// The operations of the `incomplete` updates that the end of `change` closes, when `change`
/// is an all-or-nothing change that is applied: those of [`replaced_operations`] for a
/// best-effort change. Its own updates are not among them. A store marks them in the write
/// that ends the change.
///
/// # Errors
///
/// As for [`replaced_operations`].
pub fn replaced_at_the_end(
    incomplete: &[AcceptedComponentUpdate],
    change: &ConfigurationChange,
) -> anyhow::Result<Vec<String>> {
    let mut replaced = Vec::new();
    for update in incomplete {
        for operation in &change.operations {
            let is_over = match operation {
                ConfigurationOperation::Updated {
                    before: ChangeRecord::Component(before),
                    after: ChangeRecord::Component(after),
                    plan,
                } => {
                    let is_its_own = { plan.as_ref() }
                        .is_some_and(|plan| plan.operation_id == update.operation_id);
                    after.id == update.component_id
                        && !is_its_own
                        && (plan.is_some()
                            || super::change::record_specification(before)?
                                != super::change::record_specification(after)?)
                }
                ConfigurationOperation::Deleted {
                    before: ChangeRecord::Component(before),
                } => before.id == update.component_id,
                _ => false,
            };
            if is_over {
                replaced.push(update.operation_id.clone());
            }
        }
    }
    Ok(replaced)
}

/// The operations of `completions` that complete one of the `incomplete`
/// updates or `directives`. A completion of an already completed operation
/// is harmless. While a change is open, a component can have two incomplete
/// updates, one of them of that change, and a completion is of the one that has
/// its operation.
///
/// # Errors
///
/// Returns [`ManagementError::RequestConflict`] when a completion names a
/// component whose incomplete updates have other operations.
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
        let of_component =
            |pending: &&AcceptedComponentUpdate| pending.component_id == completion.component_id;
        let mut operations = incomplete.iter().filter(of_component).peekable();
        if operations.peek().is_some() {
            anyhow::ensure!(
                operations.any(|pending| pending.operation_id == completion.operation_id),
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
/// more only while its oldest entry has an incomplete update or directive, or
/// while the pair of a change and the entry that reverses it does not fit:
/// the two are dropped together, so each kept `reverses` names a kept entry.
/// The entry of an open change is the last one, which is never dropped. Changes
/// after a revision it no longer holds are refused
/// ([`ManagementError::ChangesNotRetained`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredConfiguration {
    revision: u64,
    desired: DesiredInstance,
    /// The revision of the all-or-nothing change that is open: the last entry.
    open: Option<u64>,
    #[serde(deserialize_with = "read_entries")]
    entries: VecDeque<ConfigurationChange>,
    /// The operations of the retained entries that are complete, or closed because a later
    /// change replaced them.
    completed: BTreeSet<String>,
    /// The incomplete updates from before the first entry, when another store has their
    /// entries ([`Self::after`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    earlier_updates: Vec<AcceptedComponentUpdate>,
    /// The incomplete directives from before the first entry, as the updates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    earlier_directives: Vec<AcceptedDirective>,
    /// The revision of the newest entry dropped by retention.
    dropped_through: u64,
    /// The components whose switch the user has off.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    switched_off: BTreeSet<ComponentId>,
    receipts: BTreeMap<String, (DesiredInstance, AcceptanceReceipt)>,
    retention: Option<NonZeroUsize>,
    durable: bool,
}

/// Reads the entries of a stored journal. An entry that cannot be read is an error that
/// names its revision.
fn read_entries<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<VecDeque<ConfigurationChange>, D::Error> {
    let entries = Vec::<serde_json::Value>::deserialize(deserializer)?;
    let read = |entry: serde_json::Value| {
        let revision = entry["revision"].clone();
        ConfigurationChange::deserialize(entry).map_err(|error| {
            serde::de::Error::custom(format!(
                "the journal entry of revision {revision} cannot be read: {error}"
            ))
        })
    };
    entries.into_iter().map(read).collect()
}

impl StoredConfiguration {
    /// An unconfigured instance whose journal keeps at most `retention`
    /// entries (None keeps every entry), and whose receipts promise
    /// `durable` acceptance.
    pub fn new(retention: Option<NonZeroUsize>, durable: bool) -> Self {
        Self {
            revision: 0,
            desired: DesiredInstance::default(),
            open: None,
            entries: VecDeque::new(),
            completed: BTreeSet::new(),
            earlier_updates: Vec::new(),
            earlier_directives: Vec::new(),
            dropped_through: 0,
            switched_off: BTreeSet::new(),
            receipts: BTreeMap::new(),
            retention,
            durable,
        }
    }

    /// The configuration that goes on in memory after `committed`, which another store has with
    /// its journal: the next revision follows that one, and what is incomplete there is
    /// incomplete here. The journal begins after it and keeps at most `retention` entries.
    ///
    /// # Errors
    ///
    /// Returns [`ManagementError::ChangeInProgress`] while a change is open in `committed`.
    pub(crate) fn after(
        committed: &CommittedConfiguration,
        retention: NonZeroUsize,
    ) -> anyhow::Result<Self> {
        if let Some(open) = committed.open_change() {
            let revision = open.revision;
            return Err(ManagementError::ChangeInProgress { revision }.into());
        }
        Ok(Self {
            revision: committed.revision,
            desired: committed.desired.clone(),
            earlier_updates: committed.pending_updates.clone(),
            earlier_directives: committed.pending_directives.clone(),
            dropped_through: committed.revision,
            switched_off: committed.switched_off.clone(),
            ..Self::new(Some(retention), false)
        })
    }

    /// Whether any request was ever accepted, including an empty one.
    pub fn is_configured(&self) -> bool {
        !self.receipts.is_empty()
    }

    /// The committed configuration, with its incomplete updates and its open
    /// change.
    ///
    /// # Errors
    ///
    /// Returns an error when a journal entry's planned update cannot be read,
    /// or the open change cannot be derived from its entry.
    pub fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        Ok(CommittedConfiguration {
            revision: self.revision,
            desired: self.desired.clone(),
            pending_updates: self.incomplete()?,
            pending_directives: self.incomplete_directives(),
            open: self
                .open_entry()?
                .map(|entry| open_change(&self.desired, entry).map(Box::new))
                .transpose()?,
            switched_off: self.switched_off.clone(),
        })
    }

    /// The committed configuration as a snapshot keeps it: without the open
    /// change and the switches, which belong to the present and not to a saved configuration,
    /// and without the beginnings of the components, which say what data is there now.
    ///
    /// # Errors
    ///
    /// As for [`Self::load`].
    pub fn snapshot(&self) -> anyhow::Result<CommittedConfiguration> {
        let committed = self.load()?;
        Ok(CommittedConfiguration {
            open: None,
            desired: super::beginnings::without(committed.desired),
            switched_off: BTreeSet::new(),
            ..committed
        })
    }

    fn open_entry(&self) -> anyhow::Result<Option<&ConfigurationChange>> {
        let Some(revision) = self.open else {
            return Ok(None);
        };
        self.entries
            .back()
            .filter(|entry| entry.revision == revision)
            .map(Some)
            .with_context(|| {
                format!("the open change {revision} is not the last entry of the journal")
            })
    }

    fn incomplete_directives(&self) -> Vec<AcceptedDirective> {
        let of_entries = { self.entries.iter() }
            .flat_map(accepted_directives)
            .filter(|directive| !self.completed.contains(&directive.operation_id));
        let earlier = self.earlier_directives.iter().cloned();
        let mut incomplete: Vec<_> = earlier.chain(of_entries).collect();
        incomplete.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        incomplete
    }

    fn incomplete(&self) -> anyhow::Result<Vec<AcceptedComponentUpdate>> {
        let mut incomplete = self.earlier_updates.clone();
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

    /// Marks `operations` as complete. One from before the first entry has no entry here that
    /// a mark could belong to, so it goes.
    fn complete(&mut self, operations: impl IntoIterator<Item = String>) {
        for operation in operations {
            let had = self.earlier_updates.len() + self.earlier_directives.len();
            self.earlier_updates
                .retain(|update| update.operation_id != operation);
            self.earlier_directives
                .retain(|directive| directive.operation_id != operation);
            if self.earlier_updates.len() + self.earlier_directives.len() == had {
                self.completed.insert(operation);
            }
        }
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
        let entry = self.open_entry()?;
        let open = entry
            .map(|entry| open_change(&self.desired, entry))
            .transpose()?;
        let open = open_after(&self.desired, open.as_ref(), desired, change)?;
        let revision =
            committed_revision(self.revision, &self.desired, request_id, desired, change)?;
        // Only the reversal of the open entry is accepted while there is one.
        let void = entry.map_or_else(|| Ok(Vec::new()), accepted_operations)?;
        let replaced = change.map(|change| replaced_operations(&self.incomplete()?, change));
        let replaced = replaced.transpose()?.unwrap_or_default();
        self.entries.extend(change.cloned());
        self.complete(void);
        self.complete(replaced);
        self.open = open;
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
        self.complete(completed);
        self.retain()?;
        self.load()
    }

    /// Ends the open change as [`super::ConfigurationSession::end_change`]
    /// does.
    ///
    /// # Errors
    ///
    /// As for [`super::ConfigurationSession::end_change`].
    pub fn end_change(&mut self, revision: u64) -> anyhow::Result<CommittedConfiguration> {
        let last = self.entries.back();
        anyhow::ensure!(
            last.is_some_and(
                |entry| entry.revision == revision && entry.mode == ChangeMode::AllOrNothing
            ),
            ManagementError::ChangeNotOpen { revision }
        );
        if let Some(entry) = self.open_entry()? {
            let replaced = replaced_at_the_end(&self.incomplete()?, entry)?;
            self.complete(replaced);
        }
        self.open = None;
        self.load()
    }

    /// Keeps a switch as [`super::ConfigurationSession::set_switch`] does.
    ///
    /// # Errors
    ///
    /// As for [`Self::load`].
    pub fn set_switch(
        &mut self,
        component: &ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration> {
        match is_on {
            true => self.switched_off.remove(component),
            false => self.switched_off.insert(component.clone()),
        };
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
    /// with an incomplete update or directive. A change and the entry that
    /// reverses it go together. The last entry always stays, and only that one
    /// can be open.
    fn retain(&mut self) -> anyhow::Result<()> {
        let Some(bound) = self.retention else {
            return Ok(());
        };
        while self.entries.len() > bound.get() {
            let Some(oldest) = self.entries.front() else {
                break;
            };
            let reversed = |next: &&ConfigurationChange| next.reverses == Some(oldest.revision);
            let reversal = self.entries.get(1).filter(reversed);
            let last = reversal.unwrap_or(oldest);
            let count = 1 + usize::from(reversal.is_some());
            if self.entries.len() - count < bound.get() {
                break;
            }
            let mut operations = accepted_operations(oldest)?;
            if let Some(reversal) = reversal {
                operations.extend(accepted_operations(reversal)?);
            }
            if !operations
                .iter()
                .all(|operation| self.completed.contains(operation))
            {
                break;
            }
            for operation in &operations {
                self.completed.remove(operation);
            }
            self.dropped_through = last.revision;
            self.entries.drain(..count);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
