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

//! The report of an executed reconciliation.

use super::*;

/// Outcome of [`GraphControl::reconcile`].
///
/// Once a reconciliation commits, its report is always returned: post-commit
/// failures (creation, recovery validation, activation, deadlines) are recorded
/// in `failures` with `summary == CompletedWithFailures`, never surfaced as an
/// `Err`. Only controller cancellation aborts a committed reconciliation.
#[derive(Debug, Clone)]
#[must_use = "inspect committed, summary and failures before treating reconciliation as successful"]
pub struct ReconciliationReport {
    pub revision: GraphRevision,
    pub summary: OperationSummary,
    /// Whether `revision` is now the graph's desired topology.
    ///
    /// When false, cleanup failure left the previous desired topology intact.
    /// Successfully stopped components remain stopped; this is not a rollback
    /// claim.
    pub committed: bool,
    pub creation: BTreeMap<ComponentId, CreationOutcome>,
    /// Absent when nothing was started, or when startup did not finish within
    /// the deadline. If the graph had not settled, eligible components are
    /// queued and start automatically once in-flight lifecycle work completes.
    pub startup: Option<StartReport>,
    pub removed: BTreeSet<ComponentId>,
    pub failures: Vec<ComponentFailure>,
    /// The components whose `stop` or `dispose` failed, and that this change needs at rest.
    pub clean_up_failed: BTreeSet<ComponentId>,
    /// The components that leave the graph only after a request, because the graph does not
    /// call their `stop` or `dispose` again by itself. The rest of the change has gone on.
    pub kept: BTreeSet<ComponentId>,
    /// The change did not commit because removals failed for good. The next pass keeps those
    /// components and goes on with the rest of the change. Each pass finds others.
    pub goes_on_without_them: bool,
    /// The components that wait for a name or a resource that one of `kept` has. They are not in
    /// the graph, or as they were. The rest of the change has gone on.
    pub(crate) waiting: BTreeSet<ComponentId>,
    /// Components that the configuration has again had to leave first, and have left with this
    /// pass. The next pass brings them.
    pub(crate) brings_them_next: bool,
    /// What the graph has when the change is committed. A later look can find more.
    pub(crate) has: Option<Arc<DesiredTopology>>,
}

impl ReconciliationReport {
    /// The graph has nothing to do for the change.
    pub(in crate::graph::engine::controller) fn unchanged(graph: &Graph) -> Self {
        Self {
            revision: graph.snapshot.revision,
            summary: OperationSummary::Completed,
            committed: true,
            creation: BTreeMap::new(),
            startup: None,
            removed: BTreeSet::new(),
            failures: Vec::new(),
            clean_up_failed: BTreeSet::new(),
            kept: BTreeSet::new(),
            goes_on_without_them: false,
            waiting: BTreeSet::new(),
            brings_them_next: false,
            has: None,
        }
    }

    /// Whether the change did not commit, and only because a `stop` or a `dispose` failed.
    /// That is told at the component, and it is no error of the change (P12, P13).
    pub(crate) fn waits_for_a_clean_up(&self) -> bool {
        !self.committed
            && !self.clean_up_failed.is_empty()
            && self.clean_up_failed.len() == self.failures.len()
    }

    /// Require desired-state acceptance, not successful construction or readiness.
    /// The error retains the complete uncommitted report and its failure causes.
    pub fn ensure_committed(
        &self,
    ) -> std::result::Result<(), Box<crate::graph::LifecycleReportError>> {
        if self.committed {
            Ok(())
        } else {
            Err(Box::new(
                crate::graph::LifecycleReportError::Reconciliation(self.clone()),
            ))
        }
    }
}
