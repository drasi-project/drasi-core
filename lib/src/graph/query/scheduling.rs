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

use crate::graph::*;
use async_trait::async_trait;
use drasi_core::interface::FutureQueue;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Weak,
    },
    time::Duration,
};
use tokio::sync::watch;

/// A weak, generation-replaced view of a query's active scheduled-work queue.
/// It does not retain persistent index handles after query shutdown.
pub struct QuerySchedulingResource {
    queue: watch::Sender<Option<Weak<dyn FutureQueue>>>,
    closed: AtomicBool,
    #[cfg(feature = "test-support")]
    pub(crate) test_control: Option<crate::test_support::QueryTestControl>,
}

impl Default for QuerySchedulingResource {
    fn default() -> Self {
        Self {
            queue: watch::channel(None).0,
            closed: AtomicBool::new(false),
            #[cfg(feature = "test-support")]
            test_control: None,
        }
    }
}
impl QuerySchedulingResource {
    pub fn physical_time(&self) -> anyhow::Result<u64> {
        anyhow::ensure!(
            !self.closed.load(Ordering::Acquire),
            "query clock is closed"
        );
        #[cfg(feature = "test-support")]
        if let Some(control) = &self.test_control {
            return Ok(control.now());
        }
        Ok(u64::try_from(chrono::Utc::now().timestamp_millis())?)
    }

    pub fn connect_test_control(&self) -> anyhow::Result<Option<QuerySchedulingSession>> {
        #[cfg(feature = "test-support")]
        return self
            .test_control
            .as_ref()
            .map(|control| {
                Ok(QuerySchedulingSession {
                    inner: control.connect()?,
                })
            })
            .transpose();
        #[cfg(not(feature = "test-support"))]
        Ok(None)
    }

    pub fn observe_query(
        &self,
        _inspector: &GraphInspector,
        _id: ComponentId,
        _generation: ComponentGeneration,
    ) -> Option<QuerySchedulingObservation> {
        #[cfg(feature = "test-support")]
        return self
            .test_control
            .as_ref()
            .map(|control| QuerySchedulingObservation {
                _observer: control.observe_component(_inspector, _id, _generation),
            });
        #[cfg(not(feature = "test-support"))]
        None
    }

    pub fn bind_processing(&self, owner: &drasi_core::graph::Transaction) {
        self.ready(owner.resources().indexes().future_queue.clone());
    }

    pub fn suspend(&self) {
        self.stopped();
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn with_test_control(
        mut self,
        control: Option<crate::test_support::QueryTestControl>,
    ) -> Self {
        self.test_control = control;
        self
    }
    pub(in crate::graph) fn ready(&self, queue: Arc<dyn FutureQueue>) {
        self.queue.send_replace(Some(Arc::downgrade(&queue)));
    }
    pub(in crate::graph) fn stopped(&self) {
        self.queue.send_replace(None);
    }
    pub fn resource(self: &Arc<Self>) -> ResourceHandle {
        ResourceHandle::new(ResourceRole::FutureQueue, self.clone()).with_cleanup(self.clone())
    }
}
#[async_trait]
impl ResourceCleanup for QuerySchedulingResource {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.closed.store(true, Ordering::Release);
        self.stopped();
        Ok(())
    }
}

/// The existing test control's activation, without exposing its request sender
/// or creating a second scheduling runtime.
pub struct QuerySchedulingSession {
    #[cfg(feature = "test-support")]
    inner: crate::test_support::QueryTestSession,
}

pub struct QuerySchedulingObservation {
    _observer: Arc<dyn PublicationObserver>,
}

impl QuerySchedulingSession {
    pub fn begin(&mut self) -> bool {
        #[cfg(feature = "test-support")]
        return self.inner.begin();
        #[cfg(not(feature = "test-support"))]
        false
    }

    pub fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        #[cfg(feature = "test-support")]
        return Some(Arc::new(QueryControlWakeup(self.inner.control.clone())));
        #[cfg(not(feature = "test-support"))]
        None
    }

    pub fn complete(
        &mut self,
        _sequence: u64,
        _generation: u64,
        _persistent: bool,
        _publication: QueryPublicationMode,
    ) {
        #[cfg(feature = "test-support")]
        self.inner.complete(crate::test_support::DrainReport {
            physical_time_ms: self.inner.control.now(),
            output_sequence: _sequence,
            output_generation: _generation,
            output_persistent: _persistent,
            publication: _publication,
        });
    }
}

#[cfg(feature = "test-support")]
struct QueryControlWakeup(crate::test_support::QueryTestControl);

#[cfg(feature = "test-support")]
#[async_trait]
impl WakeupSource for QueryControlWakeup {
    async fn wait(&self) -> anyhow::Result<()> {
        self.0.notified().await;
        Ok(())
    }
    async fn has_pending(&self) -> anyhow::Result<bool> {
        Ok(true)
    }
}

/// Independent, non-destructive source of due-work notifications. The consumer
/// completes actual scheduled work in its processing transaction.
pub struct QueryScheduledSource {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    scheduling: Arc<QuerySchedulingResource>,
    sequence: Arc<AtomicU64>,
    not_before: Option<tokio::time::Instant>,
}

fn source_descriptor(id: ComponentId) -> crate::graph::Result<ComponentDescriptor> {
    ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new("out")?,
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
}

impl QueryScheduledSource {
    pub fn new(
        id: ComponentId,
        stream: StreamId,
        scheduling: Arc<QuerySchedulingResource>,
    ) -> crate::graph::Result<Self> {
        Ok(Self {
            descriptor: source_descriptor(id)?,
            stream,
            scheduling,
            sequence: Arc::new(AtomicU64::new(0)),
            not_before: None,
        })
    }
}
#[async_trait]
impl Component for QueryScheduledSource {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    crate::passive_component_lifecycle!(start);
    async fn stop(&mut self, _context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.not_before = None;
        Ok(())
    }

    crate::passive_component_lifecycle!(initialize, pause, resume, dispose);
}
#[async_trait]
impl EnvelopeSource for QueryScheduledSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        self.next_with_clock(|| chrono::Utc::now().timestamp_millis())
            .await
    }
}

impl QueryScheduledSource {
    async fn next_with_clock(
        &mut self,
        now: impl Fn() -> i64,
    ) -> anyhow::Result<Option<OutputEnvelope>> {
        let mut updates = self.scheduling.queue.subscribe();
        loop {
            if self.scheduling.closed.load(Ordering::Acquire) {
                return Ok(None);
            }
            #[cfg(feature = "test-support")]
            if self.scheduling.test_control.is_some() {
                updates.changed().await?;
                continue;
            }
            let queue = updates.borrow_and_update().as_ref().and_then(Weak::upgrade);
            let Some(queue) = queue else {
                updates.changed().await?;
                continue;
            };
            if let Some(not_before) = self.not_before.take() {
                drop(queue);
                tokio::select! {
                    changed = updates.changed() => { changed?; continue; },
                    _ = tokio::time::sleep_until(not_before) => {},
                }
                continue;
            }
            let due = queue.peek_due_time().await?;
            drop(queue);
            let Some(due) = due else {
                tokio::select! {
                    changed = updates.changed() => changed?,
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {},
                }
                continue;
            };
            let timestamp = i64::try_from(due)
                .ok()
                .and_then(chrono::DateTime::from_timestamp_millis)
                .ok_or_else(|| anyhow::anyhow!("scheduled event time is out of range"))?;
            let now = now();
            if timestamp.timestamp_millis() > now {
                let wait = (timestamp.timestamp_millis() - now).min(5000) as u64;
                tokio::select! {
                    changed = updates.changed() => changed?,
                    _ = tokio::time::sleep(Duration::from_millis(wait)) => {},
                }
                continue;
            }
            let sequence = self
                .sequence
                .load(Ordering::Acquire)
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("scheduled source sequence exhausted"))?;
            self.sequence.store(sequence, Ordering::Release);
            self.not_before = Some(tokio::time::Instant::now() + Duration::from_millis(50));
            return Ok(Some(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope: GraphChangeCodec::encode_futures_due(
                    self.stream.clone(),
                    sequence,
                    timestamp,
                )?,
            }));
        }
    }
}

pub struct QueryScheduledSourceFactory {
    descriptor: FactoryDescriptor,
}
/// The kind of a query's own scheduled source.
pub(in crate::graph) const LIB_QUERY_SCHEDULED_SOURCE: &str = "drasi.lib/query-scheduled-source";

impl Default for QueryScheduledSourceFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(LIB_QUERY_SCHEDULED_SOURCE, "1")
                    .expect("implementation"),
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("stream"),
                        ConfigurationField {
                            constraint: None,
                            value_type: ConfigurationType::String,
                            required: true,
                            secret: false,
                        },
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::from([
                    (
                        Arc::from("scheduling"),
                        ResourceRequirement::exactly_one::<QuerySchedulingResource>(
                            ResourceRole::FutureQueue,
                        ),
                    ),
                    (
                        Arc::from("catalog"),
                        ResourceRequirement {
                            minimum: 0,
                            ..ResourceRequirement::exactly_one::<QueryResultsCatalog>(
                                ResourceRole::QueryCatalog,
                            )
                        },
                    ),
                ]),
            },
        }
    }
}
#[async_trait]
impl ComponentFactory for QueryScheduledSourceFactory {
    fn describe(
        &self,
        _context: &crate::graph::ConstructionContext,
    ) -> anyhow::Result<crate::graph::ComponentDescription> {
        Ok(crate::graph::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn plan_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<crate::graph::ComponentUpdatePlan> {
        anyhow::ensure!(
            current.descriptor == proposed.descriptor
                && current.implementation == proposed.implementation
                && current.configuration == proposed.configuration,
            "scheduled query helper replacement cannot change identity or stream"
        );
        self.validate(proposed)?;
        Ok(crate::graph::ComponentUpdatePlan {
            mode: crate::graph::ComponentUpdateMode::Recreate,
            data: crate::graph::ComponentUpdateData::Preserve,
        })
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        let expected = source_descriptor(spec.descriptor.id().clone())?;
        anyhow::ensure!(
            spec.descriptor == expected,
            "scheduled source requires typed graph input"
        );
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let scheduling = context
            .resources::<QuerySchedulingResource>("scheduling")
            .map_err(ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("missing scheduling resource"))
            })?;
        let stream = context
            .configuration()
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("missing scheduled stream"))
            })?;
        let stream = StreamId::try_new(stream).map_err(ComponentCreationError::terminal)?;
        let mut source =
            QueryScheduledSource::new(context.component_id.clone(), stream, scheduling)
                .map_err(ComponentCreationError::terminal)?;
        if context.specification.dependencies.contains_key("catalog") {
            let catalog = context
                .resources::<QueryResultsCatalog>("catalog")
                .map_err(ComponentCreationError::terminal)?
                .pop()
                .ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "missing scheduled transport catalogue"
                    ))
                })?;
            source.sequence = catalog
                .transport_sequence(&source.stream)
                .map_err(ComponentCreationError::terminal)?;
        }
        Ok(ConstructedComponent::source(Box::new(source)))
    }
}

#[cfg(test)]
mod tests;
