// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

pub(in crate::graph) mod entities;
pub(crate) mod items;

use super::*;
use chrono::{DateTime, Utc};
use drasi_contracts::sync::MutexExt;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

/// One coherent controller publication of a graph's desired and observed state.
///
/// Desired and observed state come from the same publication, never from
/// separately sampled watches.
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "internals"), allow(dead_code))]
pub struct GraphInspection {
    /// The publication's sequence number, increasing by one per publication.
    pub sequence: u64,
    /// When the controller published it.
    pub timestamp: DateTime<Utc>,
    /// The desired topology.
    pub desired: Arc<GraphSnapshot>,
    /// The observed component, resource and binding state.
    pub observed: Arc<ObservedGraph>,
}

impl GraphInspection {
    /// Returns the component, resource, plugin version and plugin family
    /// entities of this publication.
    ///
    /// A plugin family disappears with its last represented version.
    pub fn topology(&self) -> GraphTopology {
        GraphTopology::new(&self.desired, &self.observed)
    }
}

struct History {
    sequence: u64,
    entries: VecDeque<Arc<GraphInspection>>,
}
struct InspectionState {
    latest: watch::Sender<Arc<GraphInspection>>,
    history: Mutex<History>,
    /// What a test does inside each publication.
    #[cfg(test)]
    in_publication: Mutex<Option<InPublication>>,
}

#[cfg(test)]
type InPublication = Box<dyn Fn(&GraphInspection) + Send + Sync>;

/// Read-only access to a graph's publications and their bounded history.
///
/// Snapshots have no live component or provider handles. The history keeps
/// the latest 256 publications.
#[derive(Clone)]
pub struct GraphInspector(Arc<InspectionState>);

impl GraphInspector {
    pub(super) fn new(desired: Arc<GraphSnapshot>, observed: Arc<ObservedGraph>) -> Self {
        let initial = Arc::new(GraphInspection {
            sequence: 0,
            timestamp: Utc::now(),
            desired,
            observed,
        });
        Self(Arc::new(InspectionState {
            latest: watch::channel(initial.clone()).0,
            history: Mutex::new(History {
                sequence: 0,
                entries: VecDeque::from([initial]),
            }),
            #[cfg(test)]
            in_publication: Mutex::new(None),
        }))
    }
    /// Calls `act` inside each publication from now on. It must not call the inspector.
    #[cfg(test)]
    pub(crate) fn in_publication(&self, act: impl Fn(&GraphInspection) + Send + Sync + 'static) {
        *self.0.in_publication.lock_recover() = Some(Box::new(act));
    }
    /// Returns the latest publication.
    pub fn snapshot(&self) -> Arc<GraphInspection> {
        self.0.latest.borrow().clone()
    }
    /// Returns the entities of the latest publication.
    pub fn topology(&self) -> GraphTopology {
        self.snapshot().topology()
    }
    /// Returns a receiver of the latest publication.
    ///
    /// It holds only the latest value: a slow reader skips publications. Use
    /// [`Self::history`] to read every transition.
    pub fn subscribe(&self) -> watch::Receiver<Arc<GraphInspection>> {
        self.0.latest.subscribe()
    }
    /// Returns the retained publications after sequence `after`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error if publications after `after` were already dropped
    /// from the history, or the history lock is poisoned.
    #[cfg(feature = "internals")]
    pub fn history(&self, after: u64) -> GraphResult<Vec<Arc<GraphInspection>>> {
        let history = self
            .0
            .history
            .lock_checked("inspection history ownership")
            .map_err(GraphError::from)?;
        if history
            .entries
            .front()
            .is_some_and(|oldest| after.saturating_add(1) < oldest.sequence)
        {
            return Err(GraphError::topology(
                "requested inspection history has been evicted; read a fresh snapshot",
            ));
        }
        Ok(history
            .entries
            .iter()
            .filter(|entry| entry.sequence > after)
            .cloned()
            .collect())
    }
    // INVARIANT: controller observation sequence exhausted
    #[allow(clippy::expect_used)]
    pub(super) fn publish(&self, desired: Arc<GraphSnapshot>, observed: Arc<ObservedGraph>) {
        if self.0.history.is_poisoned() {
            log::error!(
                "Graph inspection history lock is poisoned by a panic; publishing through it"
            );
        }
        // The history holds published snapshots only, so it stays valid after a panic.
        let mut history = self.0.history.lock_recover();
        history.sequence = history
            .sequence
            .checked_add(1)
            .expect("controller observation sequence exhausted");
        let snapshot = Arc::new(GraphInspection {
            sequence: history.sequence,
            timestamp: Utc::now(),
            desired,
            observed,
        });
        #[cfg(any(test, feature = "test-support"))]
        if let Some(previous) = history.entries.back() {
            crate::graph::component::lifecycle::record_published(
                &previous.observed,
                &snapshot.observed,
            );
        }
        history.entries.push_back(snapshot.clone());
        while history.entries.len() > 256 {
            history.entries.pop_front();
        }
        self.0.latest.send_replace(snapshot);
        #[cfg(test)]
        if let Some(act) = &*self.0.in_publication.lock_recover() {
            act(&self.snapshot());
        }
    }
}
