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

//! The owned component object of a graph node.

use super::*;

pub(super) enum NodeObject {
    Source(Box<dyn Source>),
    ContinuousModel(Box<dyn ContinuousModel>),
    Reaction(Box<dyn Reaction>),
    Service(Box<dyn super::super::Service>),
    BootstrapProvider(Box<dyn super::super::BootstrapProvider>),
    Deferred {
        specification: Arc<ComponentSpecification>,
        factory: Arc<dyn ComponentFactory>,
    },
    Unresolved(Arc<DesiredComponent>),
}

impl NodeObject {
    /// A constructed component's own declaration: its claims and relational
    /// facts; `None` for a component that is not constructed yet.
    pub(in crate::graph) fn description(&self) -> Option<drasi_contracts::InstanceDeclaration> {
        fn declared(
            component: &dyn super::super::Component,
        ) -> drasi_contracts::InstanceDeclaration {
            drasi_contracts::InstanceDeclaration::new(component.description())
                .with_claims(component.claims())
        }
        match self {
            Self::Source(component) => Some(declared(component.as_ref())),
            Self::ContinuousModel(component) => Some(declared(component.as_ref())),
            Self::Reaction(component) => Some(declared(component.as_ref())),
            Self::Service(component) => Some(declared(component.as_ref())),
            Self::BootstrapProvider(component) => Some(declared(component.as_ref())),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    pub(super) fn is_constructed(&self) -> bool {
        !matches!(self, Self::Deferred { .. } | Self::Unresolved(_))
    }

    pub(super) fn constructed(&mut self) -> anyhow::Result<&mut dyn super::super::Component> {
        match self {
            Self::Source(component) => Ok(component.as_mut()),
            Self::ContinuousModel(component) => Ok(component.as_mut()),
            Self::Reaction(component) => Ok(component.as_mut()),
            Self::Service(component) => Ok(component.as_mut()),
            Self::BootstrapProvider(component) => Ok(component.as_mut()),
            Self::Deferred { .. } | Self::Unresolved(_) => {
                anyhow::bail!("component has not been constructed")
            }
        }
    }

    pub(super) async fn initialize(
        &mut self,
        context: &super::super::InitializeContext,
    ) -> anyhow::Result<()> {
        self.constructed()?.initialize(context).await
    }

    pub(super) async fn dispose(
        &mut self,
        context: &super::super::DisposeContext,
    ) -> anyhow::Result<()> {
        if !self.is_constructed() {
            return Ok(());
        }
        self.constructed()?.dispose(context).await
    }

    pub(super) async fn pause(
        &mut self,
        context: &super::super::PauseContext,
    ) -> anyhow::Result<()> {
        self.constructed()?.pause(context).await
    }

    pub(super) async fn resume(
        &mut self,
        context: &super::super::ResumeContext,
    ) -> anyhow::Result<()> {
        self.constructed()?.resume(context).await
    }

    pub(super) fn recovery_contract(&self) -> super::super::ComponentRecovery {
        match self {
            Self::Source(component) => {
                let mut contract = if let Some(admission) = component.admission() {
                    let mut contract =
                        super::super::ComponentRecovery::admitted(admission.channel().durability())
                            .replay_to_durable_delivery();
                    contract.source_admission = Some(admission);
                    contract
                } else {
                    component.recovery_contract()
                };
                if let Some(progress) = component.recovery_progress() {
                    contract.replay_progress = Some(progress);
                }
                contract
            }
            Self::ContinuousModel(component) => {
                let mut contract = component.recovery_contract();
                if matches!(
                    contract.processing,
                    super::super::recovery::ProcessingRecovery::Stateless
                ) && component.wakeup_source().is_some()
                {
                    contract.processing =
                        super::super::recovery::ProcessingRecovery::StatelessWithWakeup;
                }
                contract
            }
            Self::Reaction(component) => component.recovery_contract(),
            Self::Service(component) => component.recovery_contract(),
            Self::BootstrapProvider(component) => component.recovery_contract(),
            Self::Deferred { .. } | Self::Unresolved(_) => {
                super::super::ComponentRecovery::default()
            }
        }
    }

    pub(super) fn query_api(&self) -> Option<Arc<super::super::QueryApi>> {
        match self {
            Self::Source(component) => component.query_api(),
            Self::ContinuousModel(component) => component.query_api(),
            Self::Reaction(component) => component.query_api(),
            Self::Service(component) => component.query_api(),
            Self::BootstrapProvider(component) => component.query_api(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    pub(super) fn source_schema_reader(&self) -> Option<Arc<dyn super::super::SourceSchemaReader>> {
        match self {
            Self::Source(component) => component.source_schema_reader(),
            Self::ContinuousModel(component) => component.source_schema_reader(),
            Self::Reaction(component) => component.source_schema_reader(),
            Self::Service(component) => component.source_schema_reader(),
            Self::BootstrapProvider(component) => component.source_schema_reader(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    pub(super) fn output_readers(&self) -> super::super::OutputReaders {
        match self {
            Self::Source(component) => component.output_readers(),
            Self::ContinuousModel(component) => component.output_readers(),
            Self::Reaction(component) => component.output_readers(),
            Self::Service(component) => component.output_readers(),
            Self::BootstrapProvider(component) => component.output_readers(),
            Self::Deferred { .. } | Self::Unresolved(_) => super::super::OutputReaders::default(),
        }
    }

    pub(super) fn descriptor(&self) -> &ComponentDescriptor {
        match self {
            Self::Source(component) => component.descriptor(),
            Self::ContinuousModel(component) => component.descriptor(),
            Self::Reaction(component) => component.descriptor(),
            Self::Service(component) => component.descriptor(),
            Self::BootstrapProvider(component) => component.descriptor(),
            Self::Deferred { specification, .. } => &specification.descriptor,
            Self::Unresolved(definition) => &definition.descriptor,
        }
    }

    pub(super) fn role(&self) -> ComponentRole {
        match self {
            Self::Source(_) => ComponentRole::Source,
            Self::ContinuousModel(_) => ComponentRole::ContinuousModel,
            Self::Reaction(_) => ComponentRole::Reaction,
            Self::Service(_) => ComponentRole::Service,
            Self::BootstrapProvider(_) => ComponentRole::BootstrapProvider,
            Self::Deferred { specification, .. } => specification.role,
            Self::Unresolved(definition) => definition.role,
        }
    }

    pub(super) fn completion(&self) -> Option<ReactionCompletion> {
        match self {
            Self::Reaction(component) => Some(component.completion()),
            Self::Deferred { specification, .. } => specification.completion,
            Self::Unresolved(definition) => definition.completion,
            _ => None,
        }
    }

    pub(super) async fn start(
        &mut self,
        context: &super::super::StartContext,
    ) -> anyhow::Result<()> {
        self.constructed()?.start(context).await
    }

    pub(super) fn binds_inputs(&self) -> bool {
        match self {
            Self::Source(_) | Self::Deferred { .. } | Self::Unresolved(_) => false,
            Self::ContinuousModel(component) => component.binds_inputs(),
            Self::Reaction(component) => component.binds_inputs(),
            Self::Service(component) => component.binds_inputs(),
            Self::BootstrapProvider(component) => component.binds_inputs(),
        }
    }

    pub(super) async fn bind_inputs(
        &mut self,
        bindings: &[super::super::InputBinding],
    ) -> anyhow::Result<()> {
        match self {
            Self::Source(_) | Self::Deferred { .. } | Self::Unresolved(_) => Ok(()),
            Self::ContinuousModel(component) => component.bind_inputs(bindings).await,
            Self::Reaction(component) => component.bind_inputs(bindings).await,
            Self::Service(component) => component.bind_inputs(bindings).await,
            Self::BootstrapProvider(component) => component.bind_inputs(bindings).await,
        }
    }

    pub(super) async fn stop(&mut self, context: &super::super::StopContext) -> anyhow::Result<()> {
        self.constructed()?.stop(context).await
    }

    /// Assess a proposed change against this live object, if it manages
    /// updates; an object that is not built cannot be asked.
    pub(super) fn assess_update(
        &self,
        current: &super::super::ComponentSpecification,
        proposed: &super::super::ComponentSpecification,
    ) -> anyhow::Result<super::super::LiveAnswer> {
        let component: &dyn super::super::Component = match self {
            Self::Source(component) => component.as_ref(),
            Self::ContinuousModel(component) => component.as_ref(),
            Self::Reaction(component) => component.as_ref(),
            Self::Service(component) => component.as_ref(),
            Self::BootstrapProvider(component) => component.as_ref(),
            Self::Deferred { .. } | Self::Unresolved(_) => {
                return Ok(super::super::LiveAnswer::Unavailable)
            }
        };
        Ok(super::super::LiveAnswer::Assessed(
            match component.management() {
                Some(management) => management.assess(current, proposed)?,
                None => None,
            },
        ))
    }

    /// The handle that assesses changes while this object runs, if it has
    /// one.
    pub(super) fn live_assessor(&self) -> Option<Arc<dyn super::super::LiveAssessor>> {
        let component: &dyn super::super::Component = match self {
            Self::Source(component) => component.as_ref(),
            Self::ContinuousModel(component) => component.as_ref(),
            Self::Reaction(component) => component.as_ref(),
            Self::Service(component) => component.as_ref(),
            Self::BootstrapProvider(component) => component.as_ref(),
            Self::Deferred { .. } | Self::Unresolved(_) => return None,
        };
        component.management()?.live_assessor()
    }

    pub(super) async fn apply_update(
        &mut self,
        context: &super::super::ApplyContext,
        update: ComponentUpdateContext,
    ) -> Result<(), super::super::ApplyError> {
        let management = self
            .constructed()
            .map_err(super::super::ApplyError::Failed)?
            .management_mut()
            .ok_or_else(|| super::super::ApplyError::Refused {
                now_requires: Some(super::super::UpdateBoundary::Replace),
                reason: "component does not provide instance management".into(),
            })?;
        management.apply(context, update).await
    }

    pub(super) fn bind_control(&mut self, control: super::super::ComponentControl) {
        match self {
            Self::Source(component) => component.bind_control(control),
            Self::ContinuousModel(component) => component.bind_control(control),
            Self::Reaction(component) => component.bind_control(control),
            Self::Service(component) => component.bind_control(control),
            Self::BootstrapProvider(component) => component.bind_control(control),
            Self::Deferred { .. } | Self::Unresolved(_) => {}
        }
    }

    pub(super) fn bind_bootstrap(&mut self, ports: super::super::BootstrapPorts) {
        match self {
            Self::Source(component) => component.bind_bootstrap(ports),
            Self::ContinuousModel(component) => component.bind_bootstrap(ports),
            Self::Reaction(component) => component.bind_bootstrap(ports),
            Self::Service(component) => component.bind_bootstrap(ports),
            Self::BootstrapProvider(component) => component.bind_bootstrap(ports),
            Self::Deferred { .. } | Self::Unresolved(_) => {}
        }
    }

    #[cfg(feature = "test-support")]
    pub(super) fn bind_test_support(
        &mut self,
        inspector: &super::super::GraphInspector,
        generation: super::super::ComponentGeneration,
        clock: Option<super::super::TestClock>,
    ) {
        if let Self::ContinuousModel(component) = self {
            component.bind_test_support(inspector, generation, clock);
        }
    }

    pub(super) fn control_handler(&self) -> Option<Arc<dyn super::super::ControlHandler>> {
        match self {
            Self::Source(component) => component.control_handler(),
            Self::ContinuousModel(component) => component.control_handler(),
            Self::Reaction(component) => component.control_handler(),
            Self::Service(component) => component.control_handler(),
            Self::BootstrapProvider(component) => component.control_handler(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    pub(super) fn worker_failures(&self) -> Option<Arc<dyn super::super::WorkerFailures>> {
        match self {
            Self::Source(component) => component.worker_failures(),
            Self::ContinuousModel(component) => component.worker_failures(),
            Self::Reaction(component) => component.worker_failures(),
            Self::Service(component) => component.worker_failures(),
            Self::BootstrapProvider(component) => component.worker_failures(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    pub(super) fn requires_readiness_confirmation(&self) -> bool {
        match self {
            Self::Source(component) => component.requires_readiness_confirmation(),
            Self::ContinuousModel(component) => component.requires_readiness_confirmation(),
            Self::Reaction(component) => component.requires_readiness_confirmation(),
            Self::Service(component) => component.requires_readiness_confirmation(),
            Self::BootstrapProvider(component) => component.requires_readiness_confirmation(),
            Self::Deferred { .. } | Self::Unresolved(_) => false,
        }
    }

    pub(super) fn observer_delivery(&self) -> Option<Arc<dyn super::super::ObserverDelivery>> {
        match self {
            Self::Reaction(component) => component.observer_delivery(),
            _ => None,
        }
    }
}
