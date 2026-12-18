// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! In-process test control, keyed by component ID: a test drives each
//! sequence source by asking for more steps, reads what each recorder
//! received, and reads and follows the current results of each results
//! view. A component that is recreated with the same ID finds the same
//! entry; a component with a new ID starts a new one. Statically linked
//! plugins share these entries with the test; a dynamically loaded library
//! has its own.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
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
    served: watch::Sender<u64>,
    refused: AtomicU64,
    denied: AtomicU64,
}

impl SourceControl {
    fn new() -> Self {
        Self {
            requested: watch::Sender::new(0),
            published: watch::Sender::new(Published::default()),
            served: watch::Sender::new(0),
            refused: AtomicU64::new(0),
            denied: AtomicU64::new(0),
        }
    }

    /// Makes the source's bootstrap provider refuse its next `count`
    /// starting states with a refused connection, as a provider does while
    /// its system is not yet accepting connections.
    pub fn refuse_snapshots(&self, count: u64) {
        self.refused.store(count, Ordering::SeqCst);
    }

    /// Makes the source's bootstrap provider deny its next `count`
    /// starting states, as a provider does whose credentials its system
    /// refuses: a failure no retry resolves.
    pub fn deny_snapshots(&self, count: u64) {
        self.denied.store(count, Ordering::SeqCst);
    }

    /// The error the provider fails this starting state with, if any; each
    /// failure counts down one of those [`Self::refuse_snapshots`] or
    /// [`Self::deny_snapshots`] asked for.
    pub(crate) fn snapshot_failure(&self) -> Option<std::io::Error> {
        let take = |left: &AtomicU64| {
            left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        };
        if take(&self.refused) {
            Some(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "the test refused the starting state",
            ))
        } else if take(&self.denied) {
            Some(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the test denied the starting state",
            ))
        } else {
            None
        }
    }

    /// How many starting states the source's bootstrap provider has served.
    /// A served starting state holds the rows of the step the source had
    /// emitted when it was read, with no cut: a subscriber takes it correctly
    /// only while the source emits nothing, so a test waits for it before
    /// asking for more steps.
    pub fn served(&self) -> u64 {
        *self.served.borrow()
    }

    /// Waits until the provider has served more than `count` starting states.
    ///
    /// # Errors
    ///
    /// When it has not within `timeout`.
    pub async fn served_after(&self, count: u64, timeout: Duration) -> anyhow::Result<()> {
        let mut served = self.served.subscribe();
        let waited = tokio::time::timeout(timeout, served.wait_for(|served| *served > count)).await;
        match waited {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) => anyhow::bail!("the source control closed"),
            Err(_) => anyhow::bail!(
                "the bootstrap provider served no starting state after the {count} it had served"
            ),
        }
    }

    pub(crate) fn serve(&self) {
        self.served.send_modify(|served| *served += 1);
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
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Image {
    /// The labels.
    pub labels: Vec<String>,
    /// The properties, as JSON text by name.
    pub properties: BTreeMap<String, String>,
}

impl Image {
    /// The properties as one JSON object, each value parsed from its text.
    ///
    /// # Errors
    ///
    /// When a property's text is not JSON.
    pub fn row(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::Value::Object(
            self.properties
                .iter()
                .map(|(name, text)| Ok((name.clone(), serde_json::from_str(text)?)))
                .collect::<anyhow::Result<_>>()?,
        ))
    }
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

/// The current results a results view holds: by input (the stream it
/// reads, by default `<producer ID>/<port>`), each element by namespace and
/// ID.
pub type Results = BTreeMap<String, BTreeMap<(String, String), Image>>;

/// A change of a results view, in the order the view applied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewEvent {
    /// The input's results were replaced by its producer's current contents
    /// (a starting state).
    Replaced {
        /// The input.
        input: String,
        /// Its results now.
        results: BTreeMap<(String, String), Image>,
    },
    /// One element of the input changed.
    Changed {
        /// The input.
        input: String,
        /// The element's namespace and ID.
        element: (String, String),
        /// The element before the change.
        before: Option<Image>,
        /// The element after the change; none when it was removed.
        after: Option<Image>,
    },
    /// The input is no longer connected; its results were dropped.
    Disconnected {
        /// The input.
        input: String,
    },
}

#[derive(Default)]
struct ViewState {
    results: Results,
    events: Vec<ViewEvent>,
    subscribers: Vec<tokio::sync::mpsc::UnboundedSender<ViewEvent>>,
}

/// The current results of one results view (`drasi.reaction/test-results-view`).
pub struct ResultsView {
    state: Mutex<ViewState>,
    version: watch::Sender<u64>,
    objects: Mutex<u64>,
}

impl Default for ResultsView {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            version: watch::Sender::new(0),
            objects: Mutex::default(),
        }
    }
}

impl ResultsView {
    /// The current results of every input.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned.
    pub fn results(&self) -> anyhow::Result<Results> {
        Ok(self.state.lock_checked("results view")?.results.clone())
    }

    /// The current results of the inputs whose stream has the default name
    /// of an output of the component `producer` (by ID), merged.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned.
    pub fn of(&self, producer: &str) -> anyhow::Result<BTreeMap<(String, String), Image>> {
        let prefix = format!("{producer}/");
        Ok(self
            .state
            .lock_checked("results view")?
            .results
            .iter()
            .filter(|(input, _)| input.starts_with(&prefix))
            .flat_map(|(_, results)| results.clone())
            .collect())
    }

    /// The current results of the producer `producer` (by ID) as rows
    /// ([`Image::row`]), in element order.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned or a property is not JSON.
    pub fn rows(&self, producer: &str) -> anyhow::Result<Vec<serde_json::Value>> {
        self.of(producer)?.values().map(Image::row).collect()
    }

    /// Waits until `condition` holds for the rows of the producer `producer`
    /// (by ID) and returns them.
    ///
    /// # Errors
    ///
    /// When it does not within `timeout`, naming the rows the view holds.
    pub async fn wait_rows(
        &self,
        producer: &str,
        mut condition: impl FnMut(&[serde_json::Value]) -> bool,
        timeout: Duration,
    ) -> anyhow::Result<Vec<serde_json::Value>> {
        let mut version = self.version.subscribe();
        let reached = tokio::time::timeout(timeout, async {
            loop {
                let rows = self.rows(producer)?;
                if condition(&rows) {
                    return Ok::<_, anyhow::Error>(rows);
                }
                version
                    .changed()
                    .await
                    .map_err(|_| anyhow::anyhow!("the results view closed"))?;
            }
        })
        .await;
        match reached {
            Ok(result) => result,
            Err(_) => anyhow::bail!(
                "the results view did not reach the expected rows of {producer}; it holds {:?}",
                self.rows(producer)?
            ),
        }
    }

    /// How many events the view has applied (it starts at 0).
    pub fn version(&self) -> u64 {
        *self.version.borrow()
    }

    /// Every event the view has applied, in order.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned.
    pub fn events(&self) -> anyhow::Result<Vec<ViewEvent>> {
        Ok(self.state.lock_checked("results view")?.events.clone())
    }

    /// Every later event of the view, in order, from now on.
    ///
    /// # Errors
    ///
    /// When the lock is poisoned.
    pub fn subscribe(&self) -> anyhow::Result<tokio::sync::mpsc::UnboundedReceiver<ViewEvent>> {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        self.state
            .lock_checked("results view")?
            .subscribers
            .push(sender);
        Ok(receiver)
    }

    /// Waits until `condition` holds for the current results.
    ///
    /// # Errors
    ///
    /// When it does not within `timeout`, naming what the view holds.
    pub async fn wait_until(
        &self,
        mut condition: impl FnMut(&Results) -> bool,
        timeout: Duration,
    ) -> anyhow::Result<Results> {
        let mut version = self.version.subscribe();
        let reached = tokio::time::timeout(timeout, async {
            loop {
                let results = self.results()?;
                if condition(&results) {
                    return Ok::<_, anyhow::Error>(results);
                }
                version
                    .changed()
                    .await
                    .map_err(|_| anyhow::anyhow!("the results view closed"))?;
            }
        })
        .await;
        match reached {
            Ok(result) => result,
            Err(_) => anyhow::bail!(
                "the results view did not reach the expected results; it holds {:?}",
                self.results()?
            ),
        }
    }

    pub(crate) fn object(&self) -> anyhow::Result<u64> {
        let mut objects = self.objects.lock_checked("results view objects")?;
        *objects += 1;
        Ok(*objects)
    }

    /// Applies `update` to the results and publishes the events it returns.
    pub(crate) fn apply<T>(
        &self,
        update: impl FnOnce(&mut Results) -> anyhow::Result<(T, Vec<ViewEvent>)>,
    ) -> anyhow::Result<T> {
        let mut state = self.state.lock_checked("results view")?;
        let (value, events) = update(&mut state.results)?;
        if !events.is_empty() {
            for event in &events {
                state
                    .subscribers
                    .retain(|subscriber| subscriber.send(event.clone()).is_ok());
            }
            state.events.extend(events.iter().cloned());
            self.version
                .send_modify(|version| *version += events.len() as u64);
        }
        Ok(value)
    }
}

fn views() -> &'static Mutex<HashMap<String, Arc<ResultsView>>> {
    static VIEWS: OnceLock<Mutex<HashMap<String, Arc<ResultsView>>>> = OnceLock::new();
    VIEWS.get_or_init(Mutex::default)
}

/// The results view with component ID `id`.
///
/// # Errors
///
/// When the registry's lock is poisoned.
pub fn results_view(id: &str) -> anyhow::Result<Arc<ResultsView>> {
    Ok(views()
        .lock_checked("results views")?
        .entry(id.to_owned())
        .or_default()
        .clone())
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
