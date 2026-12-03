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

//! `GraphRun`: the caller-polled future of a graph run.

use super::*;

/// Caller-polled controller for graph-owned component tasks. Drop requests
/// cancellation, but does not join tasks or claim that async stop hooks ran.
/// See `Graph::shutdown`.
#[must_use = "a computation run must be polled; await it to drive and clean up the graph"]
pub struct GraphRun<'a> {
    pub(super) future: Option<BoxFuture<'a, GraphResult<()>>>,
    pub(super) control: GraphControl,
    pub(super) state: watch::Sender<GraphState>,
    pub(super) finished: bool,
    pub(super) observed: watch::Sender<Arc<ObservedGraph>>,
    pub(super) inspector: super::super::GraphInspector,
    pub(super) registry: watch::Sender<Arc<GraphRegistrySnapshot>>,
    pub(super) tasks: Arc<controller::ExecutionTasks>,
}

impl GraphRun<'_> {
    pub fn control(&self) -> GraphControl {
        self.control.clone()
    }
}

impl Future for GraphRun<'_> {
    type Output = GraphResult<()>;

    // INVARIANT: active graph run
    #[allow(clippy::expect_used)]
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.future
                .as_mut()
                .expect("active graph run")
                .as_mut()
                .poll(cx)
        }));
        let result = match result {
            Ok(result) => result,
            Err(payload) => {
                self.control.cancel();
                self.tasks.cancel();
                let abandoned = self.future.take();
                let dropped =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(abandoned)));
                self.state.send_replace(GraphState::CleanupRequired);
                controller::mark_cleanup_required(&self.observed);
                self.control
                    .telemetry
                    .publish_components(&self.observed.borrow(), None);
                self.inspector.publish(
                    self.control.desired_snapshot(),
                    self.observed.borrow().clone(),
                );
                registry::publish_observed(&self.registry, self.observed.borrow().clone());
                let error = GraphError::Driver {
                    graph: self.control.desired_snapshot().id.clone(),
                    run_epoch: self.observed.borrow().run_epoch,
                    source: super::super::ComponentPanic::new(anyhow::anyhow!(
                        "{}",
                        execution::panic_message(payload)
                    ))
                    .into(),
                };
                Poll::Ready(Err(match dropped {
                    Ok(()) => error,
                    Err(payload) => GraphError::Cleanup {
                        primary: Some(Box::new(error)),
                        errors: vec![GraphError::Driver {
                            graph: self.control.desired_snapshot().id.clone(),
                            run_epoch: self.observed.borrow().run_epoch,
                            source: super::super::ComponentPanic::new(anyhow::anyhow!(
                                "driver future destruction: {}",
                                execution::panic_message(payload)
                            ))
                            .into(),
                        }],
                    },
                }))
            }
        };
        if result.is_ready() {
            self.finished = true;
        }
        result
    }
}

impl Drop for GraphRun<'_> {
    // INVARIANT: observed component
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        if !self.finished {
            self.control.cancel();
            self.tasks.cancel();
            let abandoned = self.future.take();
            if let Err(payload) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(abandoned)))
            {
                let cause = Arc::new(GraphError::Driver {
                    graph: self.control.desired_snapshot().id.clone(),
                    run_epoch: self.observed.borrow().run_epoch,
                    source: super::super::ComponentPanic::new(anyhow::anyhow!(
                        "driver future destruction: {}",
                        execution::panic_message(payload)
                    ))
                    .into(),
                });
                self.observed.send_modify(|observed| {
                    let observed = Arc::make_mut(observed);
                    for id in observed.components.keys().cloned().collect::<Vec<_>>() {
                        let node = observed
                            .components
                            .get_mut(&id)
                            .expect("observed component");
                        if node.failure.is_none() {
                            node.failure = Some(super::super::ComponentFailure {
                                phase: super::super::FailurePhase::Control,
                                disposition: super::super::FailureDisposition::Terminal,
                                cause: cause.clone(),
                                timestamp: chrono::Utc::now(),
                            });
                        }
                    }
                });
            }
            self.state.send_replace(GraphState::CleanupRequired);
            controller::mark_cleanup_required(&self.observed);
            self.control
                .telemetry
                .publish_components(&self.observed.borrow(), None);
            self.inspector.publish(
                self.control.desired_snapshot(),
                self.observed.borrow().clone(),
            );
            registry::publish_observed(&self.registry, self.observed.borrow().clone());
        }
    }
}
