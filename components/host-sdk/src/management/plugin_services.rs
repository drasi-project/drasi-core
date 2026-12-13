// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

/// An `outputSnapshots` entry is an immutable policy on an output-catalogue
/// declaration, without dependencies.
pub(super) fn validate_output_snapshots(
    config: &OutputSnapshotsConfig,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourceRole>,
) -> Result<()> {
    anyhow::ensure!(
        specification.role == ResourceRole::OutputCatalogue,
        "output snapshots require an output-catalogue resource declaration"
    );
    anyhow::ensure!(
        dependencies.is_empty(),
        "output snapshots are an immutable policy and declare no dependencies"
    );
    policy(config)?;
    Ok(())
}

fn policy(config: &OutputSnapshotsConfig) -> Result<crate::plugins::PluginOutputSnapshotsResource> {
    crate::plugins::PluginOutputSnapshotsResource::new(
        config.outputs.iter().map(|output| {
            crate::plugins::OutputSelector::new(output.component.clone(), output.port.clone())
        }),
        std::time::Duration::from_millis(config.timeout_ms),
        config.max_readers,
    )
}

/// The reader policy of an `outputSnapshots` entry. The factory combines it
/// with the constructing graph's actual output catalogue.
pub(super) fn resolve_output_snapshots(
    config: &OutputSnapshotsConfig,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<ResourceHandle> {
    validate_output_snapshots(config, specification, &dependency_roles(dependencies))?;
    Ok(ResourceHandle::new(
        ResourceRole::OutputCatalogue,
        Arc::new(policy(config)?),
    ))
}

pub(super) fn delivery_reaction_provider(
    instance: &str,
    graph: &str,
    provider: Arc<dyn drasi_core::graph::IndexProvider>,
) -> Arc<dyn drasi_core::graph::IndexProvider> {
    Arc::new(DeliveryReactionProvider {
        provider,
        graph: graph.into(),
        scope: format!(
            "plugin-delivery-reaction/{}/{instance}/{graph}",
            instance.len()
        ),
    })
}

struct DeliveryReactionProvider {
    provider: Arc<dyn drasi_core::graph::IndexProvider>,
    scope: String,
    graph: String,
}

#[async_trait]
impl drasi_core::graph::IndexProvider for DeliveryReactionProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        component: &drasi_lib::ComponentId,
    ) -> std::result::Result<drasi_core::graph::IndexBundle, drasi_core::interface::IndexError>
    {
        if graph != self.graph {
            return Err(drasi_core::interface::IndexError::other(
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "delivery reaction indexes belong to another graph",
                ),
            ));
        }
        self.provider.create_indexes(&self.scope, component).await
    }
    fn is_volatile(&self) -> bool {
        self.provider.is_volatile()
    }
    fn provider_dependency(&self) -> Option<&Arc<dyn drasi_core::graph::IndexProvider>> {
        Some(&self.provider)
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        self.provider.durability()
    }
    fn transaction_group(&self) -> Option<&drasi_core::graph::TransactionGroup> {
        self.provider.transaction_group()
    }
}
