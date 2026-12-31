// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration-owner operations: renames, query updates and removals.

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

    pub(super) async fn rename_owned_at(
        &self,
        id: ComponentId,
        generation: ComponentGeneration,
        name: ComponentName,
    ) -> anyhow::Result<()> {
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is not initialized"))?;
        let receipt = owner
            .accept_auto(crate::management::AuthoringOperation::Edit {
                generations: BTreeMap::from([(id.clone(), generation)]),
                replay: None,
                edit: Box::new(move |desired| {
                    if let Some(record) = desired
                        .topology
                        .components
                        .iter_mut()
                        .find(|record| record.descriptor.id() == &id)
                    {
                        record.name = name;
                    } else {
                        anyhow::bail!("component {id} is not owned by this configuration");
                    }
                    Ok(())
                }),
            })
            .await?;
        let status = owner.wait_applied(receipt.revision).await?;
        anyhow::ensure!(
            status.error.is_none(),
            "rename reconciliation failed: {:?}",
            status.error
        );
        Ok(())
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
