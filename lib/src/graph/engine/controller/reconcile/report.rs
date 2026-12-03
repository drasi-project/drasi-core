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
}

impl ReconciliationReport {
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
