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

//! `GraphControl`: the shared handle to a running graph's controller.

use super::*;

/// Cloneable, generation-specific stop/status handle. It never owns data senders.
/// Cancellation is idempotent. Await the run to actually finish cleanup.
#[derive(Clone)]
pub struct GraphControl {
    pub(super) telemetry: crate::observability::GraphTelemetry,
    pub(super) startup_timeout: Duration,
    pub(super) shutdown_timeout: Duration,
    pub(super) cancel: watch::Sender<bool>,
    pub(super) state: watch::Receiver<GraphState>,
    pub(super) commands: controller::CommandSender,
    pub(super) observed: watch::Receiver<Arc<ObservedGraph>>,
    pub(super) desired: watch::Receiver<Arc<GraphSnapshot>>,
    pub(super) inspector: super::super::GraphInspector,
    pub(super) peers: Arc<super::super::ControlPlane>,
    pub(super) registry: watch::Receiver<Arc<GraphRegistrySnapshot>>,
    pub(super) rejected_additions: Arc<std::sync::Mutex<Vec<Arc<addition::RejectedAddition>>>>,
    pub(super) retry_requests: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
    pub(super) management_protected: Arc<std::sync::atomic::AtomicBool>,
    pub(super) management_access: bool,
    pub(super) allow_external_component_ids: bool,
    pub(super) dependency_refresh:
        Option<Arc<dyn Fn() -> futures::future::BoxFuture<'static, GraphResult<()>> + Send + Sync>>,
    pub(super) name_editor: Option<
        Arc<
            dyn Fn(
                    ComponentId,
                    ComponentGeneration,
                    ComponentName,
                ) -> futures::future::BoxFuture<'static, GraphResult<()>>
                + Send
                + Sync,
        >,
    >,
}

impl GraphControl {
    pub(in crate::graph) fn observe_control(
        &self,
        operation: &str,
    ) -> GraphResult<crate::observability::OperationObservation> {
        let owner = crate::observability::ComponentObservations::new(self.telemetry.clone(), 0)
            .map_err(|error| GraphError::internal_cause("cannot bind control telemetry", error))?;
        let observation = owner
            .begin(
                crate::observability::ObservedOperation::Control,
                &ExecutionContext::current(),
                Default::default(),
            )
            .map_err(|error| {
                GraphError::internal_cause("cannot observe control operation", error)
            })?;
        observation.record("operation", operation);
        Ok(observation)
    }

    pub(crate) fn with_name_editor(
        mut self,
        edit: impl Fn(
                ComponentId,
                ComponentGeneration,
                ComponentName,
            ) -> futures::future::BoxFuture<'static, GraphResult<()>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.name_editor = Some(Arc::new(edit));
        self
    }

    pub(crate) fn with_dependency_refresh(
        mut self,
        refresh: impl Fn() -> futures::future::BoxFuture<'static, GraphResult<()>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.dependency_refresh = Some(Arc::new(refresh));
        self
    }

    pub(in crate::graph) async fn refresh_dependencies(&self) -> GraphResult<()> {
        if let Some(refresh) = &self.dependency_refresh {
            refresh().await?;
        }
        Ok(())
    }

    /// The immutable identity-admission policy selected by the graph's owner.
    pub fn allows_external_component_ids(&self) -> bool {
        self.allow_external_component_ids
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn output_catalogue(&self) -> super::super::OutputCatalogue {
        super::super::OutputCatalogue::from_publications(self.registry.clone(), self.state.clone())
    }

    /// Marks the next retry of the component by a reconciliation as asked
    /// for: it is made although the graph's own retries are used up, and it
    /// starts their count again (`spec/component_state.qnt`: a request).
    pub(crate) fn request_retry(&self, component: &ComponentId) {
        self.retry_requests.lock_recover().insert(component.clone());
    }

    pub(crate) fn protect_configuration(&self) {
        self.management_protected
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn management_control(&self) -> Self {
        let mut control = self.clone();
        control.management_access = true;
        control
    }

    pub(crate) fn require_configuration_write(&self) -> GraphResult<()> {
        if !self.management_access
            && self
                .management_protected
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(topology(
                "managed configuration must be changed through DrasiLib::apply_desired_state",
            ));
        }
        Ok(())
    }

    pub fn inspector(&self) -> super::super::GraphInspector {
        self.inspector.clone()
    }
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
        if let Err(error) = self.peers.close() {
            log::error!("Could not close component control channels during cancellation: {error}");
        }
    }

    pub fn state(&self) -> GraphState {
        *self.state.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<GraphState> {
        self.state.clone()
    }
}
