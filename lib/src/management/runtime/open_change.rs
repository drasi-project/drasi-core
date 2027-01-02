// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An all-or-nothing change that is open. From its acceptance until it is applied or put back
//! it is a state of the driver and not a turn: the driver serves its commands meanwhile. The
//! graph prepares the change beside the configuration from before it
//! ([`CommittedConfiguration::for_the_graph`]), applies it in one step when all is prepared,
//! and goes back when a component fails, the time limit passes or the host withdraws it.
//! [`steps`] has what the driver does with the graph, and this file what it does with the
//! store.
//!
//! The rules are 33, 34 and 52 to 58 of `lib/spec/rules/drasilib-as-a-unit.md`, and the
//! models `lib/spec/drasilib_unit.qnt` and `lib/spec/unit_change.qnt`.

use tokio::time::{Duration, Instant};

use super::update_planning::{changed_resource_recipes, moved_components, own_resources};
use super::*;
use crate::definition::{is_logged, DefinitionIssue};
use crate::management::apply::{component_location, Words};
use drasi_contracts::{configuration_change::PutBackReason, contract::Loss};

mod steps;
pub(super) use steps::InTheGraph;

/// Ceilings of the delay before a step that did not go is tried again.
const WRITE_RETRY_INITIAL: Duration = Duration::from_millis(100);
const WRITE_RETRY_MAX: Duration = Duration::from_secs(10);

/// A time limit that no clock reaches in practice, for one that is too long to add.
const FAR_AWAY: Duration = Duration::from_secs(30 * 365 * 24 * 3600);

/// The open change, as the driver knows it.
pub(super) struct OpenState {
    revision: u64,
    /// The store says that the apply has begun, and the graph applies the change. Until then
    /// the graph prepares it.
    has_begun: bool,
    /// It is to be put back, and the store does not have the put-back yet.
    putting_back: Option<PuttingBack>,
    /// When its time limit passes.
    ends: Instant,
    /// How it stops the components that it changes, also with a put-back. They are not among
    /// those of [`Driver::at_once`] before its end: until then an earlier change can stop them.
    pub(super) ways: Option<Ways>,
}

/// A put-back that the driver writes.
struct PuttingBack {
    reason: PutBackReason,
    attempts: u32,
    /// When it is written again.
    again: Instant,
}

/// When a time limit that begins now passes.
pub(super) fn end_of(limit: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(limit).unwrap_or_else(|| now + FAR_AWAY)
}

const PUT_BACK: &str = "drasi/put-back/";

/// The request ID of the put-back of `revision`: every attempt to write it, in this process or
/// in a later one, is the same request.
fn put_back_request(revision: u64) -> String {
    format!("{PUT_BACK}{revision}")
}

/// The revision that the request `request_id` puts back, if it is a put-back.
pub(crate) fn put_back_of(request_id: &str) -> Option<u64> {
    request_id.strip_prefix(PUT_BACK)?.parse().ok()
}

/// Has the store put back the open change of `revision`, and gives the entry that does so, with
/// whether the apply of the change can have begun. Calling it again after a failure gives the
/// same entry.
///
/// # Errors
///
/// Returns an error when the store did not take it or could not say so, and
/// [`ManagementError::ChangeNotOpen`] when it has no such open change.
async fn write_put_back(
    store: &dyn ConfigurationSession,
    revision: u64,
    reason: PutBackReason,
) -> Result<(ConfigurationChange, bool)> {
    let request = put_back_request(revision);
    let written = |receipt: Option<AcceptanceReceipt>| receipt.and_then(|receipt| receipt.change);
    let earlier = written(store.receipt(&request).await?);
    if let Some(entry) = earlier.filter(|entry| entry.reverses == Some(revision)) {
        return Ok((entry, true));
    }
    let committed = store.load().await?;
    let open = committed
        .open_change()
        .filter(|open| open.revision == revision)
        .ok_or(ManagementError::ChangeNotOpen { revision })?;
    let journal = store
        .configuration_changes(committed.revision.saturating_sub(1))
        .await?;
    let reversed = journal
        .iter()
        .find(|entry| entry.revision == revision)
        .context("the journal does not have the entry of the open change")?;
    // Only the begin of the apply completes the updates of an open entry. Of an entry without one
    // the store does not know it.
    let updates = crate::management::journal::accepted_updates(reversed)?;
    let mut left = updates.iter();
    let can_have_begun = left.all(|update| !committed.pending_updates.contains(update));
    let has_begun = !updates.is_empty() && can_have_begun;
    let entry = crate::management::journal::reversal(reversed, &request, reason, has_begun)?;
    let answer = store
        .commit(revision, &request, &open.previous, None, Some(&entry))
        .await;
    if let Err(error) = answer {
        // The store can have it, and only its answer is lost.
        if written(store.receipt(&request).await?).as_ref() != Some(&entry) {
            return Err(error);
        }
    }
    Ok((entry, can_have_begun))
}

/// Whom a put-back leaves something to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftFor {
    /// No graph applied the change, so there is nothing to undo.
    Nobody,
    /// The first graph of this process builds every object anew, so it only has to have the
    /// components begin again whose data the change loses, and to erase what the change added.
    /// That has data only when the apply can have begun: nothing starts before it.
    ANewGraph { can_have_begun: bool },
}

/// Records what `entry`, a put-back, asks of the graph as complete, but for what is left for
/// `left`.
async fn complete_put_back(
    store: &dyn ConfigurationSession,
    entry: &ConfigurationChange,
    left: LeftFor,
) -> Result<CommittedConfiguration> {
    let committed = store.load().await?;
    let updates = crate::management::journal::accepted_updates(entry)?;
    let directives = crate::management::journal::accepted_directives(entry);
    let begins_again = |update: &AcceptedComponentUpdate| {
        left != LeftFor::Nobody && update.plan.loses == Loss::Data
    };
    let mut done: Vec<&AcceptedComponentUpdate> = Vec::new();
    for update in &updates {
        // One from before the change is made by the same build, so one of the two is enough:
        // one that loses the data, if the put-back does.
        let mut earlier = committed.pending_updates.iter();
        let earlier = earlier.find(|it| {
            it.component_id == update.component_id && it.operation_id != update.operation_id
        });
        match earlier {
            Some(earlier) if begins_again(update) && !begins_again(earlier) => done.push(earlier),
            None if begins_again(update) => {}
            _ => done.push(update),
        }
    }
    let updates = done.into_iter();
    let updates = updates.filter(|update| committed.pending_updates.contains(update));
    let directives = directives.iter();
    let can_have_data = LeftFor::ANewGraph {
        can_have_begun: true,
    };
    let is_left = left == can_have_data;
    let directives = directives.filter(|it| !is_left && committed.pending_directives.contains(it));
    let completed: Vec<_> = updates
        .map(AcceptedComponentUpdate::completion)
        .chain(directives.map(AcceptedDirective::completion))
        .collect();
    if completed.is_empty() {
        return Ok(committed);
    }
    store.complete_updates(entry.revision, &completed).await
}

/// `committed`, after the change that an earlier process left open in the store was put back
/// (rule 56), or after the put-back that it had begun to write was finished.
///
/// # Errors
///
/// Returns an error when the store does not take the put-back. The change then stays open for
/// the next process.
pub(crate) async fn put_back_what_is_open(
    store: &dyn ConfigurationSession,
    committed: CommittedConfiguration,
) -> Result<CommittedConfiguration> {
    let Some(revision) = committed.open_change().map(|open| open.revision) else {
        if committed.pending_updates.is_empty() && committed.pending_directives.is_empty() {
            return Ok(committed);
        }
        let last = store
            .configuration_changes(committed.revision.saturating_sub(1))
            .await?
            .pop();
        return match last.filter(|last| last.reverses.is_some()) {
            Some(last) => {
                let can_have_begun = true;
                complete_put_back(store, &last, LeftFor::ANewGraph { can_have_begun }).await
            }
            None => Ok(committed),
        };
    };
    log::info!("The all-or-nothing change of revision {revision} was not finished; it is put back");
    let put_back = async {
        let reason = PutBackReason::NewInstance;
        let (entry, can_have_begun) = write_put_back(store, revision, reason).await?;
        complete_put_back(store, &entry, LeftFor::ANewGraph { can_have_begun }).await
    };
    put_back.await.with_context(|| {
        format!("the unfinished all-or-nothing change of revision {revision} is not put back")
    })
}

impl Driver {
    /// Takes over the change that `committed` has open.
    pub(super) fn opened(&mut self, committed: &CommittedConfiguration, ways: Option<Ways>) {
        let ends = self.look_at.take();
        self.open = committed.open_change().map(|open| OpenState {
            revision: open.revision,
            has_begun: false,
            putting_back: None,
            ends: ends.unwrap_or_else(Instant::now),
            ways,
        });
    }

    /// When the driver has to do something for a change by itself ([`Self::act_on_open_change`]). A
    /// shutdown leaves the change as it is.
    pub(super) fn open_change_due(&self) -> Option<Instant> {
        if self.shutdown.load(Ordering::Acquire) {
            return None;
        }
        match &self.open {
            None => self.again.or(self.look_at),
            Some(open) => Some(match (&open.putting_back, self.again) {
                (Some(it), _) => it.again,
                (None, Some(again)) => again.min(open.ends),
                (None, None) => open.ends,
            }),
        }
    }

    pub(super) fn is_putting_back(&self) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| open.putting_back.is_some())
    }

    /// Does what is due: the time limit of the change passed, its put-back is written again, or
    /// a step that did not go can be taken again ([`Self::next_step`]). Without an open change the
    /// graph looks again at a configuration that it could not take yet ([`Self::realize`]).
    pub(super) async fn act_on_open_change(&mut self) {
        self.again = None;
        let is_known = self.look_at.is_none() && self.confirmed.load(Ordering::Acquire);
        if self.open.is_none() && !is_known {
            // The answer to its acceptance was lost, so the store says whether it is open.
            if let Err(error) = self.refresh_committed().await {
                log::warn!("The store does not confirm the configuration: {error:#}");
                self.tries_again();
                return;
            }
            self.tries = 0;
            self.look_at = None;
        } else if self.open.is_none() && !self.status.borrow().reconciling {
            // A pass that came between has carried out what was too early before.
            return;
        }
        let now = Instant::now();
        let is_due = |open: &OpenState| open.putting_back.is_some() || open.ends <= now;
        if self.open.as_ref().is_some_and(is_due)
            && self.put_back(PutBackReason::TimeLimit).await.is_err()
        {
            return;
        }
        self.follow_accepted().await;
    }

    /// Puts back the open change `revision` because the host withdraws it, and gives the
    /// revision that did so.
    pub(super) async fn withdraw(&mut self, revision: u64) -> Result<u64> {
        anyhow::ensure!(
            !self.shutdown.load(Ordering::Acquire),
            ManagementError::Closed
        );
        if !self.confirmed.load(Ordering::Acquire) && !self.is_putting_back() {
            self.refresh_committed().await?;
        }
        let open = self.open.as_ref();
        anyhow::ensure!(
            open.is_some_and(|open| open.revision == revision),
            ManagementError::ChangeNotOpen { revision }
        );
        self.put_back(PutBackReason::Withdrawn).await
    }

    /// Puts the open change back, for every cause: the store has the entry first, and then the
    /// driver uses the configuration from before the change again. The first cause counts.
    /// When the store does not take it, the change stays open and the driver writes the entry
    /// again before it does anything else with the configuration. Gives the new revision.
    pub(super) async fn put_back(&mut self, reason: PutBackReason) -> Result<u64> {
        let open = self.open.as_mut().context("no change is open")?;
        let revision = open.revision;
        let has_begun = open.has_begun;
        let (reason, attempts) = match &open.putting_back {
            None => (reason, 0),
            Some(it) => (it.reason.clone(), it.attempts.saturating_add(1)),
        };
        let delay = drasi_contracts::runtime::reconnect::delay(
            WRITE_RETRY_INITIAL,
            WRITE_RETRY_MAX,
            attempts,
            None,
        );
        open.putting_back = Some(PuttingBack {
            reason: reason.clone(),
            attempts,
            again: Instant::now() + delay,
        });
        log::info!("The all-or-nothing change of revision {revision} is put back: {reason}");
        let store = self.store.clone();
        let written = async {
            let (entry, _) = write_put_back(store.as_ref(), revision, reason).await?;
            if !has_begun {
                let nobody = LeftFor::Nobody;
                let committed = complete_put_back(store.as_ref(), &entry, nobody).await?;
                return anyhow::Ok((committed, BTreeSet::new()));
            }
            // The graph has still to go back, and what it did not switch keeps its data
            // whatever the entry says.
            let updates = crate::management::journal::accepted_updates(&entry)?;
            let updates = updates.into_iter().map(|update| update.operation_id);
            let directives = crate::management::journal::accepted_directives(&entry);
            let directives = directives.into_iter().map(|it| it.operation_id);
            Ok((store.load().await?, updates.chain(directives).collect()))
        };
        let error = match written.await {
            Ok((committed, owed)) => {
                // The graph can still go back from an earlier change.
                self.owed.extend(owed);
                self.adopt_committed(committed)?;
                return Ok(self.basis.current.revision);
            }
            Err(error) if self.has_ended(&error, revision).await? => return Err(error),
            Err(error) => error.context(format!(
                "the put-back of the all-or-nothing change of revision {revision} is not \
                 stored yet, and it is written again"
            )),
        };
        log::warn!("{}", drasi_contracts::ErrorChain(&error));
        let is_known = self.store.load().await.is_ok_and(|stored| {
            let open = stored.open_change();
            open.is_some_and(|open| open.revision == revision)
        });
        if is_known {
            self.status.send_modify(|status| {
                status.error = Some(drasi_contracts::ErrorChain(&error).to_string());
            });
        } else {
            self.unconfirmed(&error);
        }
        Err(error)
    }
}

impl Driver {
    /// Whether the store refuses the put-back because it has the end of the change, of which
    /// the answer was lost. The driver has the end too then.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration of the store is not valid.
    async fn has_ended(&mut self, error: &anyhow::Error, revision: u64) -> Result<bool> {
        let is_not_open = matches!(
            error.downcast_ref(),
            Some(ManagementError::ChangeNotOpen { .. })
        );
        if !is_not_open {
            return Ok(false);
        }
        match self.store.load().await {
            Ok(stored) if stored.revision == revision && stored.open_change().is_none() => {
                self.adopt_committed(stored)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

impl Basis {
    /// What an all-or-nothing request to `proposed` cannot ask, each at its place.
    pub(super) fn refused_as_all_or_nothing(
        &self,
        proposed: &DesiredInstance,
        control: &GraphControl,
    ) -> Vec<DefinitionIssue> {
        let mut issues = self.others_under_a_name(proposed);
        issues.extend(self.resources_built_again(proposed, control));
        issues.extend(self.first_logged_graph(proposed));
        issues
    }

    /// A logged graph in the first definition of an instance. Its put-back would leave a
    /// memory graph, which the instance keeps from then on (M1).
    fn first_logged_graph(&self, proposed: &DesiredInstance) -> Option<DefinitionIssue> {
        if self.current.revision > 0 || !is_logged(proposed.graph.as_ref()) {
            return None;
        }
        let message = "the first definition of an instance chooses its graph for good, and an \
                       all-or-nothing change that is put back would leave a memory graph: name \
                       the logged graph when the instance is built (`with_graph`), or send this \
                       definition as a best-effort request";
        Some(DefinitionIssue::new("graph.kind", message))
    }

    /// The components of `proposed` of another kind, or with another ID, than the one that the
    /// graph has under their name: a change keeps the old one until its end, and a name has one
    /// component. Two components that both stay can have each other's name: the graph has both,
    /// and gives the names in one step.
    fn others_under_a_name(&self, proposed: &DesiredInstance) -> Vec<DefinitionIssue> {
        let kind = |component: &DesiredComponent| match &component.construction {
            ComponentConstruction::Factory(it) => Some(it.implementation.name.clone()),
            ComponentConstruction::External { .. } => None,
        };
        let mut issues = Vec::new();
        for after in &proposed.topology.components {
            let mut before = self.current.desired.topology.components.iter();
            let Some(before) = before.find(|before| before.name == after.name) else {
                continue;
            };
            let [old, new] = [before, after].map(|component| component.descriptor.id());
            let both_stay = || {
                proposed.topology.has_component(old)
                    && self.current.desired.topology.has_component(new)
            };
            if old != new && both_stay() {
                continue;
            }
            let name = &after.name;
            let (key, what) = match (kind(before), kind(after)) {
                (Some(old), Some(new)) if old != new => (
                    "kind",
                    format!(
                        "component `{name}` is of kind `{old}`, and an all-or-nothing change \
                         cannot put one of kind `{new}` under its name"
                    ),
                ),
                _ if old != new => (
                    "id",
                    format!(
                        "component `{name}` has the ID `{old}`, and an all-or-nothing change \
                         cannot put another component under its name"
                    ),
                ),
                _ => continue,
            };
            let place = component_location(proposed, after.descriptor.id()).unwrap_or_default();
            issues.push(DefinitionIssue::new(
                format!("{place}.{key}"),
                format!(
                    "{what}: until the change is applied the graph keeps the component that it \
                     has; give the new component another name, or send a best-effort request"
                ),
            ));
        }
        issues
    }

    /// The changed resources that a built component uses, itself or through another resource:
    /// the graph would build them again, and a put-back could not give the old one back.
    fn resources_built_again(
        &self,
        proposed: &DesiredInstance,
        control: &GraphControl,
    ) -> Vec<DefinitionIssue> {
        let before = &self.current.desired;
        let mut changed = changed_resource_recipes(&before.topology, &proposed.topology);
        // The own resources of a component come and go with it.
        let moved = moved_components(before, proposed);
        let own = own_resources(before, proposed, &moved);
        changed.retain(|resource| !own.contains(resource));
        let publication = control.registry_snapshot();
        let mut issues = Vec::new();
        for resource in &changed {
            let mut affected = BTreeSet::from([resource.clone()]);
            before.topology.include_resource_dependents(&mut affected);
            let users: BTreeSet<ComponentId> = affected
                .iter()
                .flat_map(|resource| before.topology.component_resource_users(resource))
                .filter(|id| publication.is_constructed(id))
                .collect();
            let components = before.topology.components.iter();
            let names: Vec<String> = components
                .filter(|component| users.contains(component.descriptor.id()))
                .map(|component| format!("`{}`", component.name))
                .collect();
            if names.is_empty() {
                continue;
            }
            let mut declared = proposed.providers.iter();
            let declared =
                declared.find(|it| provider_resource(it.role, &it.name).as_ref() == Some(resource));
            let place = declared.map_or_else(String::new, |it| {
                format!("{}.{}", it.role.section(), it.name)
            });
            let name = declared.map_or_else(|| resource.to_string(), |it| it.name.clone());
            issues.push(DefinitionIssue::new(
                place,
                format!(
                    "`{name}` is used by {}, and an all-or-nothing change cannot build it again: \
                     the graph could not put the old one back; declare the changed resource \
                     under another name, or send a best-effort request",
                    names.join(", ")
                ),
            ));
        }
        issues
    }
}

/// The words of an all-or-nothing request, each refused: a word gives up at once what a
/// put-back has to bring back.
pub(super) fn refused_words(words: &Words) -> Vec<DefinitionIssue> {
    let listed = [("replace", &words.replace), ("begin_again", &words.begin_again)];
    let issues = listed.into_iter().flat_map(|(word, names)| {
        names.iter().enumerate().map(move |(index, name)| {
            DefinitionIssue::new(
                format!("{word}[{index}]"),
                format!(
                    "`{word}` of component `{name}` has no place in an all-or-nothing change; \
                     send it in a best-effort request"
                ),
            )
        })
    });
    issues.collect()
}
