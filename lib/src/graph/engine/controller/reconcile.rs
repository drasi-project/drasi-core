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

use super::super::{
    resolve, validate_unbound_relationship, ComponentConstruction, DesiredComponent,
    DesiredTopology, EdgeDefinition, ImplementationIdentity, ResourceHandle, TopologyBindings,
};
use super::*;
use crate::graph::{
    ComponentRole, ComponentUpdateExecution, DependencyWait, PortDirection, RemovalPolicy,
    ResourceConstructor, ResourceId,
};
use crate::management::UpdatePlan;
use drasi_contracts::contract::Loss;
use std::future::Future;

mod commit;
mod execute;
mod kept;
mod prepare;
mod preview;
mod realize;
mod report;
mod validate;
mod waits;

use commit::*;
pub(super) use execute::execute;
use execute::record_committed;
pub(super) use kept::is_stalled;
pub(super) use prepare::Prepared;
use prepare::*;
use preview::*;
pub(super) use preview::{preview, preview_with_updates};
pub use preview::{DesiredMutation, ReconciliationPreview};
use realize::*;
pub use report::ReconciliationReport;
pub(in crate::graph) use validate::validate_bootstrap_relationships;
pub(crate) use validate::validate_definition;
use waits::*;
pub(super) use waits::{resume, settle_failure_stops, settle_operations, stop_again};

#[cfg(test)]
mod tests;

impl GraphControl {
    pub async fn preview(
        &self,
        revision: GraphRevision,
        changes: Vec<DesiredMutation>,
    ) -> GraphResult<ReconciliationPreview> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Preview {
                revision,
                changes,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub async fn reconcile(
        &self,
        preview: ReconciliationPreview,
        bindings: TopologyBindings,
    ) -> GraphResult<ReconciliationReport> {
        self.observe_control("reconcile")?
            .run_control(async {
                self.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::Reconcile {
                        preview,
                        bindings,
                        management_access: self.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                let report = result.await.map_err(|_| GraphError::ControllerClosed)??;
                Ok(report)
            })
            .await
    }
}
