// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! In-process test control, keyed by component ID: a test drives each
//! sequence source by asking for more steps, and reads what each recorder
//! received. A component that is recreated with the same ID finds the same
//! entry; a component with a new ID starts a new one. Statically linked
//! plugins share these entries with the test; a dynamically loaded library
//! has its own.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use drasi_plugin_sdk::contracts::sync::MutexExt;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::script::Rows;

/// What a sequence source has emitted: its position and the rows its steps
/// left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Published {
    /// The last step emitted (0 before the first).
    pub position: u64,
    /// The rows after that step.
    pub rows: Rows,
    /// The rows' label.
    pub label: String,
}

/// The control of one sequence source.
pub struct SourceControl {
    requested: watch::Sender<u64>,
    published: watch::Sender<Published>,
}

impl SourceControl {
    fn new() -> Self {
        Self {
            requested: watch::Sender::new(0),
            published: watch::Sender::new(Published::default()),
        }
    }

    /// What the source has emitted.
    pub fn published(&self) -> Published {
        self.published.borrow().clone()
    }

    /// The position the source has been asked to reach.
    pub fn requested(&self) -> u64 {
        *self.requested.borrow()
    }

    /// Asks the source for `steps` more steps and returns the position it is
    /// to reach; it does not wait for them.
    pub fn request(&self, steps: u64) -> u64 {
        let position = self.published.borrow().position;
        let mut target = 0;
        self.requested.send_modify(|requested| {
            *requested = (*requested).max(position) + steps;
            target = *requested;
        });
        target
    }

    /// Waits until the source has emitted the step at `target`.
    ///
    /// # Errors
    ///
    /// When it has not within `timeout`.
    pub async fn reached(&self, target: u64, timeout: Duration) -> anyhow::Result<Published> {
        let mut published = self.published.subscribe();
        let reached = tokio::time::timeout(timeout, async {
            published
                .wait_for(|current| current.position >= target)
                .await
                .map(|current| current.clone())
        })
        .await;
        match reached {
            Ok(Ok(published)) => Ok(published),
            Ok(Err(_)) => anyhow::bail!("the source control closed"),
            Err(_) => anyhow::bail!(
                "the source did not reach step {target} (it is at {})",
                self.published.borrow().position
            ),
        }
    }

    /// Asks for `steps` more steps and waits until they are emitted.
    ///
    /// # Errors
    ///
    /// When they are not within `timeout`.
    pub async fn emit(&self, steps: u64, timeout: Duration) -> anyhow::Result<Published> {
        let target = self.request(steps);
        self.reached(target, timeout).await
    }

    /// Waits until a step after `position` is requested.
    pub(crate) async fn requested_after(&self, position: u64) {
        let mut requested = self.requested.subscribe();
        // The sender lives as long as this control, so the wait ends only
        // with a request.
        let _ = requested.wait_for(|requested| *requested > position).await;
    }

    pub(crate) fn publish(&self, position: u64, rows: &Rows, label: &str) {
        self.published.send_replace(Published {
            position,
            rows: rows.clone(),
            label: label.to_owned(),
        });
    }
}

fn sources() -> &'static Mutex<HashMap<String, Arc<SourceControl>>> {
    static SOURCES: OnceLock<Mutex<HashMap<String, Arc<SourceControl>>>> = OnceLock::new();
    SOURCES.get_or_init(Mutex::default)
}

/// The control of the sequence source with component ID `id`.
///
/// # Errors
///
/// When the registry's lock is poisoned.
pub fn source(id: &str) -> anyhow::Result<Arc<SourceControl>> {
    Ok(sources()
        .lock_checked("sequence source controls")?
        .entry(id.to_owned())
        .or_insert_with(|| Arc::new(SourceControl::new()))
        .clone())
}

/// What a received change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    /// An element was added.
    Insert,
    /// An element changed.
    Update,
    /// An element was removed.
    Delete,
}

/// One change a recorder received, in the order received.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Received {
    /// The change.
    pub operation: Operation,
    /// The element's namespace.
    pub namespace: String,
    /// The element's ID.
    pub element: String,
    /// The element's labels.
    pub labels: Vec<String>,
    /// The element's properties before the change, as this recorder last
    /// received them.
    pub before: Option<BTreeMap<String, serde_json::Value>>,
    /// The element's properties after the change; none for a delete.
    pub after: Option<BTreeMap<String, serde_json::Value>>,
    /// The stream of the envelope that carried it.
    pub stream: String,
    /// The envelope's sequence.
    pub sequence: u64,
    /// The change's index in its envelope, and the envelope's change count.
    pub change: (usize, usize),
    /// The delivery ID, for a recorder with delivery tracking.
    pub delivery: Option<String>,
    /// Which constructed object of the recorder received it, from 1.
    pub object: u64,
}

/// What one recorder received.
pub struct Recording {
    received: Mutex<Vec<Received>>,
    count: watch::Sender<usize>,
    objects: Mutex<u64>,
}

impl Default for Recording {
    fn default() -> Self {
        Self {
            received: Mutex::default(),
            count: watch::Sender::new(0),
            objects: Mutex::default(),
        }
    }
}

impl Recording {
    /// Every change received, in order.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned.
    pub fn received(&self) -> anyhow::Result<Vec<Received>> {
        Ok(self.received.lock_checked("recording")?.clone())
    }

    /// How many changes have been received.
    pub fn len(&self) -> usize {
        *self.count.borrow()
    }

    /// Whether nothing has been received.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Waits until `count` changes have been received.
    ///
    /// # Errors
    ///
    /// When they have not within `timeout`.
    pub async fn wait_for(&self, count: usize, timeout: Duration) -> anyhow::Result<()> {
        let mut received = self.count.subscribe();
        let reached = tokio::time::timeout(timeout, async {
            received
                .wait_for(|received| *received >= count)
                .await
                .map(|_| ())
        })
        .await;
        match reached {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => anyhow::bail!("the recording closed"),
            Err(_) => anyhow::bail!(
                "the recorder did not receive {count} changes (it has {})",
                self.len()
            ),
        }
    }

    /// The elements as the received changes leave them, by namespace and
    /// ID: their labels and properties.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned.
    pub fn state(&self) -> anyhow::Result<BTreeMap<(String, String), Image>> {
        Ok(fold(&self.received()?))
    }

    pub(crate) fn object(&self) -> anyhow::Result<u64> {
        let mut objects = self.objects.lock_checked("recording objects")?;
        *objects += 1;
        Ok(*objects)
    }

    pub(crate) fn current(
        &self,
        namespace: &str,
        element: &str,
    ) -> anyhow::Result<Option<BTreeMap<String, serde_json::Value>>> {
        Ok(self
            .received
            .lock_checked("recording")?
            .iter()
            .rev()
            .find(|received| received.namespace == namespace && received.element == element)
            .and_then(|received| received.after.clone()))
    }

    pub(crate) fn push(&self, received: Received) -> anyhow::Result<()> {
        let mut entries = self.received.lock_checked("recording")?;
        entries.push(received);
        self.count.send_replace(entries.len());
        Ok(())
    }

    pub(crate) fn restore(&self, received: Vec<Received>) -> anyhow::Result<()> {
        let mut entries = self.received.lock_checked("recording")?;
        if entries.is_empty() {
            *entries = received;
            self.count.send_replace(entries.len());
        }
        Ok(())
    }
}

/// An element's labels and properties.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Image {
    /// The labels.
    pub labels: Vec<String>,
    /// The properties, as JSON text by name.
    pub properties: BTreeMap<String, String>,
}

/// The elements `received` leaves, by namespace and ID.
pub fn fold(received: &[Received]) -> BTreeMap<(String, String), Image> {
    let mut state = BTreeMap::new();
    for change in received {
        let key = (change.namespace.clone(), change.element.clone());
        match &change.after {
            Some(after) => {
                state.insert(
                    key,
                    Image {
                        labels: change.labels.clone(),
                        properties: after
                            .iter()
                            .map(|(name, value)| (name.clone(), value.to_string()))
                            .collect(),
                    },
                );
            }
            None => {
                state.remove(&key);
            }
        }
    }
    state
}

fn recordings() -> &'static Mutex<HashMap<String, Arc<Recording>>> {
    static RECORDINGS: OnceLock<Mutex<HashMap<String, Arc<Recording>>>> = OnceLock::new();
    RECORDINGS.get_or_init(Mutex::default)
}

/// What the recorder with component ID `id` received.
///
/// # Errors
///
/// When the registry's lock is poisoned.
pub fn recording(id: &str) -> anyhow::Result<Arc<Recording>> {
    Ok(recordings()
        .lock_checked("recordings")?
        .entry(id.to_owned())
        .or_default()
        .clone())
}
