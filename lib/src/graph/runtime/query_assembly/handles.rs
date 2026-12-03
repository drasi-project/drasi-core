// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component handles and starting a query through its handle.

use super::*;

impl Runtime {
    pub(crate) fn component_handle(&self, id: &ComponentId) -> anyhow::Result<ComponentHandle> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let handle = control.component_handle_by_id(id)?;
        if self.query_declarations_at(&publication)?.contains_key(id) {
            return Ok(
                handle.with_lifecycle_members(super::super::graph_query::query_members(
                    &publication,
                    id,
                ))?,
            );
        }
        Ok(handle)
    }

    pub(in crate::graph::runtime) async fn start_query_handle(
        self: &Arc<Self>,
        handle: &ComponentHandle,
    ) -> anyhow::Result<()> {
        handle.observed()?;
        let control = self.control()?;
        let publication = control.registry_snapshot();
        anyhow::ensure!(
            publication
                .observed
                .components
                .get(handle.id())
                .is_some_and(|observed| observed.generation == handle.generation()),
            GraphError::StaleGeneration
        );
        let mut selected = handle.clone();
        if self
            .query_declarations_at(&publication)?
            .get(handle.id())
            .is_some_and(|declaration| declaration.failure.is_some())
        {
            let owner = self.configuration_owner()?;
            let owner = owner
                .get()
                .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
            let status = owner.reconcile().await?;
            anyhow::ensure!(
                status.error.is_none(),
                "query retry failed: {:?}",
                status.error
            );
            if let Some(cause) = self
                .query_declarations_at(&control.registry_snapshot())?
                .get(handle.id())
                .and_then(|declaration| declaration.failure.clone())
            {
                return Err(GraphError::Reported { cause }.into());
            }
            selected = control.component_handle_by_id(handle.id())?;
        }
        let current = control.registry_snapshot();
        let members = super::super::graph_query::query_members(&current, selected.id());
        if members
            .keys()
            .any(|id| current.observed.components[id].failure.is_some())
        {
            let stopped = control.stop_members(members).await?;
            if stopped.summary != OperationSummary::Completed {
                return Err(LifecycleReportError::Stop(stopped).into());
            }
        }
        let result = super::super::graph_query::start_query(
            &control,
            selected.id(),
            Some(selected.generation()),
        )
        .await;
        result.map_err(|error| {
            let publication = control.registry_snapshot();
            let mut failures = vec![error];
            if publication
                .observed
                .components
                .get(selected.id())
                .is_some_and(|observed| observed.generation == selected.generation())
            {
                for member in
                    super::super::graph_query::query_members(&publication, selected.id()).keys()
                {
                    if let Some(failure) = publication
                        .observed
                        .components
                        .get(member)
                        .and_then(|observed| observed.failure.as_ref())
                    {
                        failures.push(anyhow::Error::new(GraphError::Reported {
                            cause: failure.cause.clone(),
                        }));
                    }
                }
            }
            let recovery = publication
                .desired
                .specifications
                .get(selected.id())
                .and_then(|spec| spec.configuration.get("recovery"))
                .and_then(|value| match value {
                    ConfigurationValue::Literal(value) => value.as_str(),
                    _ => None,
                })
                .unwrap_or("strict");
            let recovery = if recovery == "autoReset" {
                "AutoReset"
            } else {
                "Strict"
            };
            anyhow::Error::new(crate::error::OperationFailures::new(
                format!(
                    "Query '{}' startup under {recovery} recovery failed",
                    selected.id()
                ),
                failures,
            ))
        })
    }
}
