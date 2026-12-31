// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{config::ComponentName, DrasiLib, DrasiLibBuilder};

/// What a test sets on a builder that a program cannot set there.
pub(crate) trait BuilderFixtures: Sized {
    /// The builder of an instance that permits external IDs.
    fn with_external_ids(self) -> Self;
}

impl BuilderFixtures for DrasiLibBuilder {
    fn with_external_ids(mut self) -> Self {
        self.allow_external_component_ids = Some(true);
        self
    }
}

pub(crate) trait CoreFixtures {
    /// Remove the component `name` and wait until the graph no longer has
    /// it: `remove_component` answers when the removal is accepted.
    async fn remove_settled(&self, name: &str) -> crate::Result<crate::management::ApplyOutcome>;
    /// Remove the component `name` and wait until the graph no longer has
    /// that component, whatever else is still settling.
    async fn remove_gone(&self, name: &str) -> crate::Result<crate::management::ApplyOutcome>;
}

impl CoreFixtures for DrasiLib {
    async fn remove_settled(&self, name: &str) -> crate::Result<crate::management::ApplyOutcome> {
        let removed = self.remove_component(name).await?;
        self.settled(removed.revision).await?;
        Ok(removed)
    }

    async fn remove_gone(&self, name: &str) -> crate::Result<crate::management::ApplyOutcome> {
        let id = self
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new(name).map_err(anyhow::Error::from)?)
            .map_err(anyhow::Error::from)?
            .id()
            .clone();
        let removed = self.remove_component(name).await?;
        let control = self.graph_runtime.control()?;
        let mut publications = control.subscribe_registry();
        loop {
            let publication = publications.borrow_and_update().clone();
            if !publication.observed.components.contains_key(&id)
                && !publication
                    .desired
                    .nodes
                    .iter()
                    .any(|node| node.descriptor.id() == &id)
            {
                break;
            }
            publications
                .changed()
                .await
                .map_err(|_| crate::DrasiError::ShutDown)?;
        }
        Ok(removed)
    }
}
