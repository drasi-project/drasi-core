// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{sync::Arc, time::Duration};

use crate::graph::*;

pub(crate) const INSTANCE_GRAPH_ID: &str = "__drasi_lib_runtime__";
pub(crate) type ComponentBatchDeclaration =
    Box<dyn FnOnce(&mut ComponentIds) -> GraphResult<ComponentBatch> + Send>;

/// Component declarations and supplied bindings for one instance-level addition.
pub struct ComponentBatch {
    pub definition: DesiredTopology,
    pub bindings: TopologyBindings,
}

impl ComponentBatch {
    /// Graph identity used by components embedded in a `DrasiLib` instance.
    ///
    /// Use this for directly constructed query and resource definitions. The
    /// enclosing instance ID is a separate application and storage scope.
    pub const GRAPH_ID: &'static str = INSTANCE_GRAPH_ID;

    pub fn builder() -> ComponentBatchBuilder {
        ComponentBatchBuilder {
            inner: Graph::builder(Self::GRAPH_ID),
        }
    }

    pub fn auto_start(mut self, enabled: bool) -> Self {
        for component in &mut self.definition.components {
            component.lifecycle.auto_start = enabled;
        }
        self
    }
}

/// Assemble components, resources and connections without starting their work.
pub struct ComponentBatchBuilder {
    inner: GraphBuilder,
}

impl ComponentBatchBuilder {
    pub fn source(mut self, name: ComponentName, source: Box<dyn Source>) -> Self {
        self.inner = self.inner.source(name, source);
        self
    }

    pub fn continuous_model(
        mut self,
        name: ComponentName,
        model: Box<dyn ContinuousModel>,
    ) -> Self {
        self.inner = self.inner.continuous_model(name, model);
        self
    }

    pub fn reaction(mut self, name: ComponentName, reaction: Box<dyn Reaction>) -> Self {
        self.inner = self.inner.reaction(name, reaction);
        self
    }

    pub fn service(mut self, name: ComponentName, service: Box<dyn Service>) -> Self {
        self.inner = self.inner.service(name, service);
        self
    }

    pub fn component(
        mut self,
        name: ComponentName,
        specification: ComponentSpecification,
        factory: Arc<dyn ComponentFactory>,
    ) -> Self {
        self.inner = self.inner.component(name, specification, factory);
        self
    }

    pub fn declare_resource(mut self, specification: ResourceSpecification) -> GraphResult<Self> {
        self.inner = self.inner.declare_resource(specification)?;
        Ok(self)
    }

    pub fn resource_configuration(
        mut self,
        resource: ResourceId,
        configuration: crate::graph::ResourceEntry,
    ) -> GraphResult<Self> {
        self.inner = self.inner.resource_configuration(resource, configuration)?;
        Ok(self)
    }

    pub fn provide_resource(
        mut self,
        id: ResourceId,
        resource: ResourceHandle,
    ) -> GraphResult<Self> {
        self.inner = self.inner.provide_resource(id, resource)?;
        Ok(self)
    }

    pub fn resource_dependency(
        mut self,
        resource: ResourceId,
        dependency: ResourceId,
        purpose: crate::graph::ResourcePurpose,
    ) -> GraphResult<Self> {
        self.inner = self
            .inner
            .resource_dependency(resource, dependency, purpose)?;
        Ok(self)
    }

    pub fn connect(mut self, edge: EdgeDefinition, provider: Box<dyn PipeProvider>) -> Self {
        self.inner = self.inner.connect(edge, provider);
        self
    }

    pub fn bind_stream(mut self, output: Endpoint, stream: StreamId) -> Self {
        self.inner = self.inner.bind_stream(output, stream);
        self
    }

    pub fn lifecycle_policy(mut self, component: ComponentId, policy: LifecyclePolicy) -> Self {
        self.inner = self.inner.lifecycle_policy(component, policy);
        self
    }

    pub fn relationship_policy(mut self, edge: EdgeDefinition, policy: RelationshipPolicy) -> Self {
        self.inner = self.inner.relationship_policy(edge, policy);
        self
    }

    pub fn input_merge(mut self, component: ComponentId, policy: InputMergePolicy) -> Self {
        self.inner = self.inner.input_merge(component, policy);
        self
    }

    pub fn require_downstream_ready(mut self, component: ComponentId) -> Self {
        self.inner = self.inner.require_downstream_ready(component);
        self
    }

    pub fn requirements(mut self, requirements: PipeRequirements) -> Self {
        self.inner = self.inner.requirements(requirements);
        self
    }

    pub fn require_recovery(mut self, requirement: crate::graph::RecoveryRequirement) -> Self {
        self.inner = self.inner.require_recovery(requirement);
        self
    }

    pub fn cleanup_timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.cleanup_timeout(timeout);
        self
    }

    pub fn build(self) -> GraphResult<ComponentBatch> {
        self.inner.build_components()
    }
}
