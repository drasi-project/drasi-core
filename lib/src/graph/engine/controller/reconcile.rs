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
    recovery, resolve, validate_unbound_relationship, ComponentConstruction, DesiredComponent,
    DesiredPipe, DesiredRelationship, DesiredTopology, EdgeDefinition, EdgeSnapshot,
    ImplementationIdentity, ResourceHandle, ResourceSpecification, TopologyBindings,
};
use super::*;
use crate::graph::{
    ComponentFactory, ComponentRole, ComponentUpdateData, ComponentUpdateExecution,
    ComponentUpdateMode, DependencyWait, PipeProvider, PortDirection, RemovalPolicy,
    ResourceConstructor, ResourceId, ResourceRole,
};
use std::future::Future;

mod commit;
mod execute;
mod prepare;
mod preview;
mod realize;
mod report;
mod validate;
mod waits;

use commit::*;
pub(super) use execute::execute;
pub(super) use prepare::Prepared;
use prepare::*;
use preview::*;
pub(super) use preview::{check_protected, preview, preview_with_updates};
pub use preview::{DesiredMutation, ReconciliationPreview};
use realize::*;
pub use report::ReconciliationReport;
pub(in crate::graph) use validate::validate_bootstrap_relationships;
pub(crate) use validate::validate_definition;
#[cfg(test)]
pub(super) use waits::quiesce;
use waits::*;
pub(super) use waits::{drive, resume, settle_propagated_stops};

#[cfg(test)]
mod commit_tests;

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
        self.reconcile_with_activation(preview, bindings, None)
            .await
    }

    pub(crate) async fn reconcile_with_activation(
        &self,
        preview: ReconciliationPreview,
        bindings: TopologyBindings,
        activation: Option<(ComponentId, crate::graph::instance::StartupCancellation)>,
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
                        activation,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                let report = result.await.map_err(|_| GraphError::ControllerClosed)??;
                if report.committed {
                    self.refresh_dependencies().await?;
                }
                Ok(report)
            })
            .await
    }
}
