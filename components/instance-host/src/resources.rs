// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_lib::{graph::*, management::ManagementResourceResolver};

/// The instance's resource resolver. It resolves the `childSupervisor`
/// entry to the host's child supervisor, when it has one, forwards every
/// other entry, and keeps weak access to resolved QoS journals, so
/// composition shutdown can read a durable bridge ingress journal's
/// subscriber progress. The graph owns the resources.
pub struct InstanceResources {
    inner: Arc<dyn ManagementResourceResolver>,
    #[cfg(unix)]
    supervisor: Option<crate::ChildSupervisor>,
    scope: Mutex<Option<(String, String)>>,
    journals: Mutex<BTreeMap<ResourceId, Weak<QosChannel>>>,
}

impl InstanceResources {
    pub fn new(inner: Arc<dyn ManagementResourceResolver>) -> Self {
        Self {
            inner,
            #[cfg(unix)]
            supervisor: None,
            scope: Mutex::new(None),
            journals: Mutex::new(BTreeMap::new()),
        }
    }

    /// Resolves the `childSupervisor` entry to `supervisor`: the host can
    /// run child instances. The host keeps owning the supervisor; the graph
    /// never stops or closes it.
    #[cfg(unix)]
    pub fn with_child_supervisor(mut self, supervisor: crate::ChildSupervisor) -> Self {
        self.supervisor = Some(supervisor);
        self
    }

    /// A live graph-owned QoS journal resolved by this instance.
    pub fn journal(&self, resource: &ResourceId) -> Result<Arc<QosChannel>> {
        self.journals
            .lock_checked("journal resource access")?
            .get(resource)
            .and_then(Weak::upgrade)
            .context("bridge admission journal is not a live graph-owned resource")
    }
}

#[async_trait]
impl ManagementResourceResolver for InstanceResources {
    fn application_stores(&self) -> std::collections::BTreeSet<String> {
        self.inner.application_stores()
    }

    fn validate_transition(
        &self,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> Result<()> {
        self.inner.validate_transition(previous, desired)
    }

    async fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> Result<ResourceHandle> {
        self.resolve_with_dependencies(instance, graph, specification, entry, &BTreeMap::new())
            .await
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        {
            let mut scope = self.scope.lock_checked("resource scope")?;
            let identity = (instance.to_owned(), graph.to_owned());
            if let Some(current) = scope.as_ref() {
                ensure!(
                    current == &identity,
                    "an instance resource resolver cannot be shared across graph/instance owners"
                );
            } else {
                *scope = Some(identity);
            }
        }
        #[cfg(unix)]
        if let (ResourceEntry::ChildSupervisor {}, Some(supervisor)) = (entry, &self.supervisor) {
            ensure!(
                dependencies.is_empty(),
                "a childSupervisor entry has no dependencies"
            );
            ensure!(
                specification.role == ResourceRole::Component,
                "a childSupervisor entry is a Component resource"
            );
            return Ok(ResourceHandle::new(
                ResourceRole::Component,
                Arc::new(crate::ChildSupervisorResource(supervisor.clone())),
            ));
        }
        let handle = self
            .inner
            .resolve_with_dependencies(instance, graph, specification, entry, dependencies)
            .await?;
        if let Ok(journal) = handle.get::<QosChannel>() {
            let mut journals = self.journals.lock_checked("journal resource access")?;
            journals.retain(|_, value| value.strong_count() > 0);
            journals.insert(specification.id.clone(), Arc::downgrade(&journal));
        }
        Ok(handle)
    }
}

#[cfg(test)]
mod tests;
