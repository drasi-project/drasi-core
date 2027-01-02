// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The owner of the configuration that the graph follows, and the logs of a removed component.

use super::*;

impl Runtime {
    pub(crate) fn attach_configuration_owner(
        &self,
        owner: Weak<OnceLock<crate::management::Management>>,
    ) -> anyhow::Result<()> {
        self.configuration_owner
            .set(owner)
            .map_err(|_| anyhow::anyhow!("configuration owner already attached"))
    }

    pub(super) fn configuration_owner(
        &self,
    ) -> anyhow::Result<Arc<OnceLock<crate::management::Management>>> {
        self.configuration_owner
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))
    }

    /// Clears the log history of the components that `before` had and the
    /// graph no longer has: a removed component's logs go with it, whichever
    /// request removed it.
    pub(crate) async fn forget_removed_logs(
        &self,
        before: &GraphRegistrySnapshot,
    ) -> anyhow::Result<()> {
        let now = self.control()?.desired_snapshot();
        for node in before.desired.nodes.iter() {
            let id = node.descriptor.id();
            if now
                .nodes
                .iter()
                .any(|current| current.descriptor.id() == id)
            {
                continue;
            }
            let key =
                crate::observability::ComponentLogKey::new(&self.config.id, node.role, id.clone());
            self.logs.remove_component_by_key(&key).await?;
        }
        Ok(())
    }
}
