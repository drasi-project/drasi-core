// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The driver's part in isolated components (4.6): the graph gets the
//! instance's own share of the configuration, the isolation host each
//! group's share, and the directives and updates a child carries out are
//! completed once it applied them.

use super::*;
use crate::management::isolation::{self, IsolatedShare};
use crate::management::{AcceptedDirective, DirectiveAction};

impl Driver {
    /// The instance's own share of `desired`, which its graph runs, with
    /// its bridges on this run's sockets.
    pub(super) fn local_share(&self, desired: &DesiredInstance) -> Result<DesiredInstance> {
        let mut local = isolation::share(desired, None);
        isolation::place_bridges(&mut local, desired, &mut || self.bridge_directory())?;
        Ok(local)
    }

    fn bridge_directory(&self) -> Result<std::path::PathBuf> {
        self.basis
            .temporary
            .area
            .as_ref()
            .context("bridges between isolated components need the instance's temporary directory")?
            .bridges()
    }

    /// Whether an accepted directive is carried out by a child instance.
    pub(super) fn isolated_directive(&self, directive: &AcceptedDirective) -> bool {
        matches!(
            directive.action,
            DirectiveAction::Replace | DirectiveAction::BeginAgain | DirectiveAction::Restart
        ) && isolation::group_of(&self.basis.current.desired, &directive.component_id).is_some()
    }

    /// The share of `group` in `configuration`, with this run's environment
    /// and the accepted directives a child carries out.
    fn share_of(&self, configuration: &DesiredInstance, group: &str) -> Result<IsolatedShare> {
        let mut desired = isolation::share(configuration, Some(group));
        isolation::place_bridges(&mut desired, configuration, &mut || self.bridge_directory())?;
        let temporary_directory = self
            .basis
            .temporary
            .area
            .as_ref()
            .context("isolated components need the instance's temporary directory")?
            .child(group)?;
        let directives = self
            .isolated_directives()
            .iter()
            .filter_map(|directive| {
                let id = directive.component_id.clone();
                match directive.action {
                    DirectiveAction::Replace => Some(ChangeDirective::Replace(vec![id])),
                    DirectiveAction::BeginAgain => Some(ChangeDirective::BeginAgain(vec![id])),
                    DirectiveAction::Restart => Some(ChangeDirective::Restart(vec![id])),
                    DirectiveAction::Erase => None,
                }
            })
            .collect();
        // One that leaves the group is only in what the group ran last.
        let both = [Some(configuration), self.isolated_applied.as_ref()];
        let is_of_the_group = |id: &&ComponentId| {
            let mut both = both.iter().flatten();
            both.any(|of| isolation::group_of(of, id) == Some(group))
        };
        let at_once = self.at_once.iter().filter(is_of_the_group).cloned();
        Ok(IsolatedShare {
            group: group.to_owned(),
            revision: self.basis.current.revision,
            instance_id: self.basis.instance_id.clone(),
            desired,
            directives,
            at_once: at_once.collect(),
            parameters: self.basis.parameters.clone(),
            temporary_directory,
        })
    }

    /// What the children run first when the isolation groups change from
    /// what they last applied to `next` ([`isolation::transitional`]).
    pub(super) fn transition(&self, next: &DesiredInstance) -> Option<DesiredInstance> {
        isolation::transitional(self.isolated_applied.as_ref()?, next)
    }

    /// The accepted directives a child carries out, by ID.
    fn isolated_directives(&self) -> Vec<AcceptedDirective> {
        self.basis
            .current
            .pending_directives
            .iter()
            .filter(|directive| self.isolated_directive(directive))
            .cloned()
            .collect()
    }

    /// Has the isolation host run each group's share of `configuration`,
    /// with the accepted directives a child carries out. A group the
    /// isolation groups last ran and `configuration` does not have runs an
    /// empty share, so that its child erases the components it ran and its
    /// bridge reactions stop while their sources run. With `retain`, it then
    /// stops the children of the groups `configuration` does not have.
    pub(super) async fn push_shares(
        &mut self,
        configuration: &DesiredInstance,
        retain: bool,
    ) -> Result<()> {
        let mut groups = isolation::groups(configuration);
        let Some(host) = self.basis.isolation.clone() else {
            anyhow::ensure!(
                groups.is_empty(),
                "the configuration runs components in isolation groups ({}), and this host cannot run child instances",
                groups.into_iter().collect::<Vec<_>>().join(", ")
            );
            return Ok(());
        };
        if let Some(applied) = &self.isolated_applied {
            groups.extend(isolation::groups(applied));
        }
        let mut failures = Vec::new();
        for group in &groups {
            let share = self.share_of(configuration, group)?;
            if let Err(error) = host.apply(share).await {
                failures.push(error.context(format!("isolation group `{group}`")));
            }
        }
        if retain {
            let groups = isolation::groups(configuration);
            if let Err(error) = host.retain(&groups).await {
                failures.push(error.context("stopping the children of removed isolation groups"));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(OperationFailures::new(
                "the isolated components did not apply their configuration",
                failures,
            )
            .into())
        }
    }

    /// Records that the isolation groups run `configuration`, and completes
    /// the accepted directives and updates the children carried out.
    pub(super) async fn finish_isolated(&mut self, configuration: &DesiredInstance) -> Result<()> {
        self.isolated_applied = Some(configuration.clone());
        let pending = self.isolated_directives();
        let updates: Vec<_> = self
            .basis
            .current
            .pending_updates
            .iter()
            .filter(|update| isolation::group_of(configuration, &update.component_id).is_some())
            .map(crate::management::AcceptedComponentUpdate::completion)
            .collect();
        if pending.is_empty() && updates.is_empty() {
            return Ok(());
        }
        let completed: Vec<_> = pending
            .iter()
            .map(AcceptedDirective::completion)
            .chain(updates.iter().cloned())
            .collect();
        let result = self
            .store
            .complete_updates(self.basis.current.revision, &completed)
            .await;
        // A readback resolves an acknowledgement lost after durable completion.
        self.refresh_committed().await?;
        if pending.iter().any(|done| {
            self.basis
                .current
                .pending_directives
                .iter()
                .any(|pending| pending.operation_id == done.operation_id)
        }) || updates.iter().any(|done| {
            self.basis
                .current
                .pending_updates
                .iter()
                .any(|pending| pending.operation_id == done.operation_id)
        }) {
            result?;
            anyhow::bail!("configuration store did not confirm completed directives");
        }
        Ok(())
    }
}
