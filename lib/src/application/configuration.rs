// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{Arc, Weak};

use drasi_contracts::{
    configuration_change::{
        publication::{configuration_items, Publication},
        ConfigurationChange,
    },
    contract::{prelude::*, ComponentObject},
};
use tokio::sync::watch;

use super::{only_drasi_lib, Builds, NoSettings, Program};
use crate::management::{
    configuration_records, CommittedConfiguration, ConfigurationSession, ManagementError,
};

const OUT: &str = "out";
/// The value of the state with the last revision that the source has sent.
const SENT: &str = "sent";

/// The journal of an instance: its configuration store, and the revisions that the
/// owner of the configuration takes from it.
#[derive(Clone)]
pub(crate) struct ConfigurationJournal {
    /// The owner of the configuration has the store, and closes it at the end.
    pub(crate) store: Weak<dyn ConfigurationSession>,
    pub(crate) committed: watch::Receiver<CommittedConfiguration>,
    pub(crate) graph_id: String,
}

/// The source that sends each committed change of the configuration as one record
/// (specification 7.6): `drasi.source/configuration-changes`.
///
/// It keeps no copy of the configuration: a reader starts from the stored one, and
/// the changes come from the journal, which folds to the stored one. Both say their
/// revision, so the reader gets each change once.
pub(super) struct ConfigurationChanges {
    journal: ConfigurationJournal,
    instance_id: String,
    /// The revision at which it was built. Its first output begins after it.
    from: u64,
}

impl ConfigurationChanges {
    fn publication(&self) -> Publication<'_> {
        Publication {
            instance_id: &self.instance_id,
            graph_id: &self.journal.graph_id,
        }
    }

    fn store(&self) -> Result<Arc<dyn ConfigurationSession>> {
        let store = self.journal.store.upgrade();
        store.ok_or_else(|| Error::permanent("the instance has ended"))
    }

    /// The changes after `sent`, up to `head`: all of them, or an error.
    async fn changes(&self, sent: u64, head: u64) -> Result<Vec<ConfigurationChange>> {
        let changes = self.store()?.configuration_changes(sent).await;
        let mut changes = changes.map_err(|error| {
            let why = format!("the journal of the configuration cannot be read: {error:#}");
            match error.downcast_ref::<ManagementError>() {
                Some(ManagementError::ChangesNotRetained { .. }) => Error::permanent(why),
                _ => Error::retryable(why),
            }
        })?;
        changes.retain(|change| change.revision <= head);
        let ends = |change: &ConfigurationChange| (change.from_revision, change.revision);
        let (first, last) = (changes.first().map(ends), changes.last().map(ends));
        if first.map(|(from, _)| from) != Some(sent) || last.map(|(_, to)| to) != Some(head) {
            return Err(Error::permanent(format!(
                "the journal of the configuration does not have every change after revision {sent}"
            )));
        }
        Ok(changes)
    }
}

fn not_written(error: impl Into<anyhow::Error>) -> Error {
    let error = error.into();
    Error::permanent(format!(
        "the configuration cannot be written as graph data: {error:#}"
    ))
}

#[component("drasi/configuration-changes")]
impl Source for ConfigurationChanges {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output(OUT);
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        only_drasi_lib()
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut committed = self.journal.committed.clone();
        let mut sent = match out.state().get(SENT).await? {
            Some(sent) => sent,
            None => {
                // A later object of the component goes on from here too.
                let begins = out.push(OUT, Changes::new());
                begins.with_state(SENT, self.from).await?;
                self.from
            }
        };
        loop {
            let head = committed.borrow_and_update().revision;
            if head > sent {
                for change in self.changes(sent, head).await? {
                    let changes = change.to_changes(&self.publication());
                    out.push(OUT, changes.map_err(not_written)?)
                        .as_of(change.revision)
                        .with_state(SENT, change.revision)
                        .await?;
                }
                sent = head;
            }
            if committed.changed().await.is_err() {
                // The instance has ended.
                return Ok(());
            }
        }
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        // The form that is used can differ from the one that the changes lead from.
        let committed = self.store()?.load().await.map_err(|error| {
            Error::retryable(format!(
                "the stored configuration cannot be read: {error:#}"
            ))
        })?;
        let records = configuration_records(&committed.desired).map_err(not_written)?;
        let items = configuration_items(records.values(), &self.publication());
        let items = items.map_err(not_written)?;
        Ok(Present::of(items.into_iter().map(Change::insert)).as_of(committed.revision))
    }
}

/// Builds the sources of configuration changes.
pub(super) struct Journals(pub(super) Program);

impl Builds for Journals {
    fn build(&self, _: &serde_json::Value, build: &Build, _: StateView) -> Result<ComponentObject> {
        let journal = self.0.instance()?.journal.clone();
        let from = journal.committed.borrow().revision;
        let source = ConfigurationChanges {
            journal,
            instance_id: build.instance_id.to_string(),
            from,
        };
        Ok(source.into_object())
    }
}
